//! The write half: what starts a turn, and how its stream is followed (`docs/port-notes.md` §12).
//!
//! Reading lives on loopback where no cookie is needed (§10–11). A turn does not: the hosted page
//! `POST`s it to its own origin, authenticated by one cookie, and follows a resumable server-sent
//! stream. The shapes here are the page's own — `POST /api/workspace/cloud/sends` with an `Origin`
//! header, then `GET /api/workspace/cloud/runs/{id}/stream?after={seq}`, with the plain poll of
//! `…/runs/{id}?after={seq}` as the fallback when a stream cannot be held.
//!
//! Two facts measured rather than assumed (§12): the credential is `bootstrap.sessionToken` (the
//! vault's own token is refused with 401), and a `POST` to a `cloud/*` route is refused with 403
//! unless the hosted `Origin` is stated, which a browser sends for free.
//!
//! Nothing here fires on its own. A turn spends the account's credits, so the only caller is the
//! composer, when a person presses Enter.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde_json::{Value, json};

/// The boot's own session, kept instead of dropped: `bootstrap` answers with the account, the
/// short opaque token the cloud API accepts, and the hosted page's URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub account: String,
    pub token: String,
    /// `https://freebuff.com` — scheme and authority only, which is what `Origin` must say.
    pub origin: String,
}

impl Session {
    /// `{"accountId":…,"sessionToken":…,"url":"https://…/workspace"}` → the three fields a client
    /// needs. `None` when the reply is not a signed-in boot.
    pub fn parse(reply: &Value) -> Option<Session> {
        let account = string(reply, "accountId")?;
        let token = string(reply, "sessionToken")?;
        let url = string(reply, "url")?;
        Some(Session {
            account,
            token,
            origin: origin_of(&url)?,
        })
    }
}

/// `https://freebuff.com/workspace?tab=1` → `https://freebuff.com`. The origin is what a browser
/// states in `Origin`, so the path and the query are not part of it.
pub fn origin_of(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let host = rest
        .split(['/', '?', '#'])
        .next()
        .filter(|host| !host.is_empty())?;
    Some(format!("{scheme}://{host}"))
}

/// One event out of a run's stream. `seq` is what a reconnect resumes from (`after={seq}`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub seq: Option<u64>,
    pub name: String,
    pub data: String,
}

impl Event {
    /// The event's own JSON, when its `data:` is JSON. Queues, questions and status all ride here.
    pub fn json(&self) -> Option<Value> {
        serde_json::from_str(&self.data).ok()
    }

    /// `queued` | `running` | `completed` | `cancelled` | `failed`, when the event says.
    pub fn status(&self) -> Option<String> {
        let value = self.json()?;
        string(&value, "status").or_else(|| value.get("run").and_then(|run| string(run, "status")))
    }
}

/// A poll's answer: the run's status when the reply states one, and the events it carried.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Poll {
    pub status: Option<String>,
    pub events: Vec<Event>,
}

/// `queued` | `running` | `completed` | `cancelled` | `failed` — the states a run can be in, of
/// which the last three are the ones nothing follows.
pub fn is_settled(status: &str) -> bool {
    matches!(status, "completed" | "cancelled" | "failed")
}

/// What the composer emits, in the page's own field names (§12). Everything optional is left out
/// rather than sent empty, which is what the page does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    pub workspace: String,
    pub prompt: String,
    pub model: String,
    pub effort: String,
    /// `build` | `mission`; `mission` additionally carries a `mission` object.
    pub agent_mode: String,
    pub project: Option<String>,
    /// Marks a follow-up in a thread that already exists.
    pub existing_chat: bool,
}

impl Turn {
    pub fn new(workspace: &str, prompt: &str) -> Turn {
        Turn {
            workspace: workspace.to_string(),
            prompt: prompt.to_string(),
            model: "codebuff".to_string(),
            effort: "high".to_string(),
            agent_mode: "build".to_string(),
            project: None,
            existing_chat: true,
        }
    }

    /// The body of a `sends` call. `runId` is minted here, because the stream is opened with it.
    pub fn body(&self, run_id: &str, owner: &str) -> Value {
        let mut body = json!({
            "workspaceId": self.workspace,
            "runId": run_id,
            "instanceId": format!("cloud-{}", self.workspace),
            "prompt": self.prompt,
            "model": self.model,
            "agentMode": self.agent_mode,
            "effort": self.effort,
            "ownerId": owner,
            "existingChat": self.existing_chat,
        });
        if let Some(project) = &self.project {
            body["projectId"] = json!(project);
        }
        if self.agent_mode == "mission" {
            body["mission"] = json!({ "prompt": self.prompt, "effort": self.effort });
        }
        body
    }
}

/// A uuid for `runId`. The id is the client's, and the stream is later opened with it, so it has to
/// be minted before the `POST`. Random bytes, formatted as a v4 uuid; no crate needed for that.
pub fn new_run_id() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        // A fallback that is still unique enough for one run id: the clock and the pid.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        bytes[..8].copy_from_slice(&now.to_le_bytes());
        bytes[8..12].copy_from_slice(&std::process::id().to_le_bytes());
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// The hosted cloud API, on its own origin with the boot's token.
pub struct Cloud {
    pub origin: String,
    pub token: String,
}

impl Cloud {
    pub fn new(session: &Session) -> Cloud {
        Cloud::open(&session.origin, &session.token)
    }

    /// The origin and the token, without a `Session`: what the tests use, and what a caller
    /// holding the two separately can use.
    pub fn open(origin: &str, token: &str) -> Cloud {
        Cloud {
            origin: origin.to_string(),
            token: token.to_string(),
        }
    }

    /// Start a turn. The reply carries the run's id; a body that names none is a refusal, not a run.
    pub fn send(&self, body: &Value) -> Result<String, String> {
        let path = "/api/workspace/cloud/sends";
        let (status, text) = self.call("POST", path, Some(body))?;
        let value: Value = serde_json::from_str(&text)
            .map_err(|err| format!("{path}: unreadable reply ({err})"))?;
        if !(200..300).contains(&status) {
            let why = string(&value, "error").unwrap_or_else(|| "the turn was refused".to_string());
            return Err(why);
        }
        string(&value, "runId")
            .or_else(|| value.get("run").and_then(|run| string(run, "id")))
            .or_else(|| string(&value, "id"))
            .ok_or_else(|| "sends answered with no run id".to_string())
    }

    /// A run's next events by polling, which is the fallback when a stream cannot be held. The
    /// reply is either a list of events or an object carrying them; either way it can also state
    /// the run's own status, which is the one thing a client has to know to stop following it.
    pub fn poll(&self, run: &str, after: u64) -> Result<Poll, String> {
        let path = format!("/api/workspace/cloud/runs/{run}?after={after}");
        let (status, text) = self.call("GET", &path, None)?;
        if !(200..300).contains(&status) {
            return Err(refusal(&path, status, &text));
        }
        let value: Value = serde_json::from_str(&text)
            .map_err(|err| format!("{path}: unreadable reply ({err})"))?;
        Ok(Poll {
            status: string(&value, "status")
                .or_else(|| value.get("run").and_then(|run| string(run, "status"))),
            events: events_of(&value),
        })
    }

    /// A run's stream, gone through event by event. The page treats a 500-event page as "there may
    /// be more" and re-opens; a caller gets the same by returning the last sequence it saw and
    /// calling again with that as `after`.
    pub fn stream(
        &self,
        run: &str,
        after: u64,
        on_event: &mut dyn FnMut(Event) -> bool,
    ) -> Result<u64, String> {
        let path = format!("/api/workspace/cloud/runs/{run}/stream?after={after}");
        let mut wire = connect(&self.origin)?;
        let authority = authority_of(&self.origin)?;
        let mut head = format!(
            "GET {path} HTTP/1.1\r\nhost: {authority}\r\naccept: text/event-stream\r\n\
             cookie: {COOKIE}={}\r\norigin: {}\r\nconnection: close\r\n\r\n",
            self.token, self.origin
        );
        // A turn is slow by nature: the page holds the stream open for 150 s before re-opening it.
        wire.set_timeout(Duration::from_secs(150))?;
        wire.write_all(head.as_bytes())
            .map_err(|err| format!("{path}: {err}"))?;
        head.clear();

        let (status, _headers, body) = read_head(wire).map_err(|err| format!("{path}: {err}"))?;
        if !(200..300).contains(&status) {
            let mut text = String::new();
            body.take(4096).read_to_string(&mut text).ok();
            return Err(refusal(&path, status, &text));
        }
        let lines = Lines::new(body);
        let mut last = after;
        let mut event = Event {
            seq: None,
            name: "message".to_string(),
            data: String::new(),
        };
        let mut lines = lines;
        while let Some(line) = lines.line()? {
            if line.is_empty() {
                if !event.data.is_empty() {
                    if let Some(seq) = event.seq {
                        last = last.max(seq);
                    }
                    if !on_event(event.clone()) {
                        return Ok(last);
                    }
                }
                event = Event {
                    seq: None,
                    name: "message".to_string(),
                    data: String::new(),
                };
                continue;
            }
            if line.starts_with(':') {
                continue; // a comment, which is how a keepalive arrives
            }
            let (field, rest) = match line.split_once(':') {
                Some((field, rest)) => (field, rest.strip_prefix(' ').unwrap_or(rest)),
                None => (line.as_str(), ""),
            };
            match field {
                "event" => event.name = rest.to_string(),
                "id" => event.seq = rest.trim().parse().ok(),
                "data" => {
                    if !event.data.is_empty() {
                        event.data.push('\n');
                    }
                    event.data.push_str(rest);
                }
                _ => {}
            }
        }
        Ok(last)
    }

    /// Stop a run. `source` is one of `stop`, `send_now` or `system`; anything else is not a stop
    /// the server knows. The shell has no stop button yet — the route is here because §12 records
    /// it, and a stop is the other half of a turn that spends credits.
    #[allow(dead_code)]
    pub fn cancel(&self, run: &str, source: &str) -> Result<(), String> {
        let path = format!("/api/workspace/cloud/runs/{run}/cancel");
        let body = json!({ "source": source });
        let (status, text) = self.call("POST", &path, Some(&body))?;
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(refusal(&path, status, &text))
        }
    }

    /// The questions a run is waiting on, which also arrive in the stream. Answered by `POST`ing
    /// `{id, answer: {skipped, answers}}` to the same path. No question card is drawn yet, so
    /// nothing calls it; the route is part of what §12 records.
    #[allow(dead_code)]
    pub fn questions(&self, run: &str) -> Result<Value, String> {
        let path = format!("/api/workspace/cloud/runs/{run}/questions");
        let (status, text) = self.call("GET", &path, None)?;
        if !(200..300).contains(&status) {
            return Err(refusal(&path, status, &text));
        }
        serde_json::from_str(&text).map_err(|err| format!("{path}: unreadable reply ({err})"))
    }

    /// One request/reply pair. `floor: 1` rides the two `cloud/*` POSTs the page sets it on, and
    /// nothing else (§12).
    fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<(u16, String), String> {
        let text = body.map(Value::to_string);
        let mut wire = connect(&self.origin)?;
        wire.set_timeout(Duration::from_secs(60))?;
        let authority = authority_of(&self.origin)?;
        let mut head = format!(
            "{method} {path} HTTP/1.1\r\nhost: {authority}\r\naccept: application/json\r\n\
             cookie: {COOKIE}={}\r\norigin: {}\r\nconnection: close\r\n",
            self.token, self.origin
        );
        if method == "POST" && path.starts_with("/api/workspace/cloud/") {
            head.push_str("floor: 1\r\n");
        }
        if let Some(text) = &text {
            head.push_str(&format!(
                "content-type: application/json\r\ncontent-length: {}\r\n",
                text.len()
            ));
        }
        head.push_str("\r\n");
        if let Some(text) = &text {
            head.push_str(text);
        }
        wire.write_all(head.as_bytes())
            .map_err(|err| format!("{path}: {err}"))?;
        let (status, _headers, mut body) =
            read_head(wire).map_err(|err| format!("{path}: {err}"))?;
        let mut text = String::new();
        body.read_to_string(&mut text)
            .map_err(|err| format!("{path}: {err}"))?;
        Ok((status, text))
    }
}

/// The cookie the hosted page is authenticated by. Measured in §12: it takes the boot's session
/// token, and the vault's token (a different session, on the auth origin) is refused.
pub const COOKIE: &str = "__Secure-next-auth.session-token";

/// A non-2xx answer, in the server's own words when it has any.
fn refusal(path: &str, status: u16, body: &str) -> String {
    let why = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|value| string(&value, "error"))
        .unwrap_or_else(|| body.trim().lines().next().unwrap_or("").to_string());
    if why.is_empty() {
        format!("{path}: HTTP {status}")
    } else {
        format!("{path}: {why} (HTTP {status})")
    }
}

/// The events in a poll reply: a bare list, or an object with an `events` list.
pub fn events_of(value: &Value) -> Vec<Event> {
    let list = match value {
        Value::Array(list) => Some(list.as_slice()),
        _ => value
            .get("events")
            .and_then(Value::as_array)
            .map(Vec::as_slice),
    };
    list.unwrap_or_default()
        .iter()
        .map(|item| Event {
            seq: item.get("seq").and_then(Value::as_u64),
            name: string(item, "type")
                .or_else(|| string(item, "event"))
                .unwrap_or_else(|| "message".to_string()),
            data: item.to_string(),
        })
        .collect()
}

/// `https://freebuff.com` → `freebuff.com`, the `host` header.
fn authority_of(origin: &str) -> Result<String, String> {
    let (_scheme, rest) = origin
        .split_once("://")
        .ok_or_else(|| format!("{origin} is not an origin"))?;
    if rest.is_empty() {
        return Err(format!("{origin} carries no host"));
    }
    Ok(rest.to_string())
}

/// The transport. `https` goes through rustls with the roots this build carries; `http` is the
/// plain socket, which is how the tests reach a fake cloud on loopback — no test can be allowed to
/// depend on the internet, and none of them should need a certificate.
fn connect(origin: &str) -> Result<Wire, String> {
    let (scheme, rest) = origin
        .split_once("://")
        .ok_or_else(|| format!("{origin} is not an origin"))?;
    let (host, port) = match rest.rsplit_once(':') {
        Some((host, port)) if !host.contains(']') || host.starts_with('[') => (
            host.to_string(),
            port.parse::<u16>()
                .map_err(|_| format!("{origin}: bad port"))?,
        ),
        _ => (rest.to_string(), if scheme == "https" { 443 } else { 80 }),
    };
    let tcp =
        TcpStream::connect((host.as_str(), port)).map_err(|err| format!("{origin}: {err}"))?;
    if scheme != "https" {
        return Ok(Wire::Plain(tcp));
    }
    let config = tls_config().ok_or_else(|| format!("{origin}: no TLS client"))?;
    let name = rustls::pki_types::ServerName::try_from(host.clone())
        .map_err(|_| format!("{origin}: {host} is not a server name"))?;
    let conn =
        rustls::ClientConnection::new(config, name).map_err(|err| format!("{origin}: {err}"))?;
    Ok(Wire::Tls(Box::new(rustls::StreamOwned::new(conn, tcp))))
}

/// The shipped roots, and the `ring` provider rather than `aws-lc-rs`, which wants cmake on
/// Windows. Built once; a config that cannot be made is `None` rather than a panic at startup.
fn tls_config() -> Option<Arc<rustls::ClientConfig>> {
    static CONFIG: OnceLock<Option<Arc<rustls::ClientConfig>>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let roots = rustls::RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
            };
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let config = rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .ok()?
                .with_root_certificates(roots)
                .with_no_client_auth();
            Some(Arc::new(config))
        })
        .clone()
}

/// The socket, either way: everything above reads it as bytes.
enum Wire {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Wire {
    fn set_timeout(&mut self, timeout: Duration) -> Result<(), String> {
        let tcp = match self {
            Wire::Plain(tcp) => tcp,
            Wire::Tls(stream) => &stream.sock,
        };
        tcp.set_read_timeout(Some(timeout))
            .and_then(|()| tcp.set_write_timeout(Some(timeout)))
            .map_err(|err| err.to_string())
    }
}

impl Read for Wire {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Wire::Plain(tcp) => tcp.read(buf),
            Wire::Tls(stream) => stream.read(buf),
        }
    }
}

impl Write for Wire {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Wire::Plain(tcp) => tcp.write(buf),
            Wire::Tls(stream) => stream.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Wire::Plain(tcp) => tcp.flush(),
            Wire::Tls(stream) => stream.flush(),
        }
    }
}

/// A reply's status, its headers, and a reader for its body.
type Head = (u16, Vec<(String, String)>, Box<dyn Read + Send>);

/// Split a reply's head off the socket, and hand back a reader for whatever body follows it —
/// chunked or not, as the reply says.
fn read_head(mut wire: Wire) -> Result<Head, String> {
    let mut raw = Vec::new();
    let mut byte = [0u8; 1];
    while !raw.ends_with(b"\r\n\r\n") {
        let n = wire.read(&mut byte).map_err(|err| err.to_string())?;
        if n == 0 {
            return Err("the reply ended before its headers".to_string());
        }
        raw.push(byte[0]);
        if raw.len() > 64 * 1024 {
            return Err("the reply's headers are too long".to_string());
        }
    }
    let text = String::from_utf8_lossy(&raw).into_owned();
    let mut lines = text.split("\r\n");
    let status: u16 = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| "unreadable status line".to_string())?;
    let mut headers = Vec::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
    }
    let chunked = headers
        .iter()
        .any(|(name, value)| name == "transfer-encoding" && value.contains("chunked"));
    let length = headers
        .iter()
        .find(|(name, _)| name == "content-length")
        .and_then(|(_, value)| value.parse::<usize>().ok());
    Ok((status, headers, Box::new(Body::new(wire, chunked, length))))
}

/// A body reader: identity bytes up to `content-length`, or de-chunked bytes.
struct Body {
    wire: Wire,
    chunked: bool,
    /// Bytes still expected on the identity path; `None` means "until the socket closes".
    left: Option<usize>,
    /// The chunk being read: bytes still owed, and whether the last `CRLF` was eaten.
    chunk_left: usize,
    chunk_started: bool,
    done: bool,
}

impl Body {
    fn new(wire: Wire, chunked: bool, length: Option<usize>) -> Body {
        Body {
            wire,
            chunked,
            left: length,
            chunk_left: 0,
            chunk_started: false,
            done: false,
        }
    }

    fn byte(&mut self) -> std::io::Result<Option<u8>> {
        let mut byte = [0u8; 1];
        loop {
            match self.wire.read(&mut byte) {
                Ok(0) => return Ok(None),
                Ok(_) => return Ok(Some(byte[0])),
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            }
        }
    }

    /// The next chunk's size line, hex, ahead of the chunk itself.
    fn chunk_size(&mut self) -> std::io::Result<Option<usize>> {
        let mut digits = String::new();
        while let Some(byte) = self.byte()? {
            match byte {
                b'\n' => break,
                b'\r' => {}
                b';' => {
                    // A chunk extension: the rest of the line is not part of the size.
                    while let Some(byte) = self.byte()? {
                        if byte == b'\n' {
                            break;
                        }
                    }
                    break;
                }
                _ => digits.push(byte as char),
            }
        }
        if digits.is_empty() {
            return Ok(None);
        }
        usize::from_str_radix(digits.trim(), 16)
            .map(Some)
            .map_err(|_| std::io::Error::other("unreadable chunk size"))
    }
}

impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.done || buf.is_empty() {
            return Ok(0);
        }
        if !self.chunked {
            let want = match self.left {
                Some(0) => {
                    self.done = true;
                    return Ok(0);
                }
                Some(left) => buf.len().min(left),
                None => buf.len(),
            };
            let n = self.wire.read(&mut buf[..want])?;
            if n == 0 {
                self.done = true;
                return Ok(0);
            }
            if let Some(left) = &mut self.left {
                *left -= n;
            }
            return Ok(n);
        }
        if self.chunk_left == 0 {
            if self.chunk_started {
                // The CRLF that ends the previous chunk.
                let mut eaten = 0;
                while eaten < 2 {
                    match self.byte()? {
                        Some(byte) if byte == b'\r' || byte == b'\n' => eaten += 1,
                        Some(_) => break,
                        None => {
                            self.done = true;
                            return Ok(0);
                        }
                    }
                }
                self.chunk_started = false;
            }
            match self.chunk_size()? {
                Some(0) => {
                    self.done = true;
                    return Ok(0);
                }
                Some(size) => self.chunk_left = size,
                None => {
                    self.done = true;
                    return Ok(0);
                }
            }
        }
        let want = buf.len().min(self.chunk_left);
        let n = self.wire.read(&mut buf[..want])?;
        if n == 0 {
            self.done = true;
            return Ok(0);
        }
        self.chunk_left -= n;
        self.chunk_started = true;
        Ok(n)
    }
}

/// Lines on top of a body: server-sent events are lines, and reading them a line at a time is what
/// keeps a stream live instead of waiting for the socket to close.
struct Lines {
    body: Box<dyn Read + Send>,
    pending: Vec<u8>,
    done: bool,
}

impl Lines {
    fn new(body: Box<dyn Read + Send>) -> Lines {
        Lines {
            body,
            pending: Vec::new(),
            done: false,
        }
    }

    fn line(&mut self) -> Result<Option<String>, String> {
        loop {
            if let Some(at) = self.pending.iter().position(|byte| *byte == b'\n') {
                let mut line: Vec<u8> = self.pending.drain(..=at).collect();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
            }
            if self.done {
                if self.pending.is_empty() {
                    return Ok(None);
                }
                let line = std::mem::take(&mut self.pending);
                return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
            }
            let mut buf = [0u8; 4096];
            match self.body.read(&mut buf) {
                Ok(0) => self.done = true,
                Ok(n) => self.pending.extend_from_slice(&buf[..n]),
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
                Err(err) => return Err(err.to_string()),
            }
        }
    }
}

fn string(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}
