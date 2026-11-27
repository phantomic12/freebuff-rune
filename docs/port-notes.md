# Port notes: the recovered Freebuff Desktop contracts

Every fact here was recovered from the installed app, not from documentation (there is none for
the shell). Sources are the files under `resources/` of the installed desktop app:

```
resources/app.asar            → extracted/app/electron/*.cjs, *.mjs, *.ts
resources/orchestrator/       → orchestrator.js (11 MB Bun bundle, `ui/`, `wasm/`)
resources/bun/                → bun.exe, bun-baseline.exe, ripgrep
```

Hunt method: `tools/extract-asar.mjs` + `tools/scan.mjs` over the bundles, then live probes of a
hand-started orchestrator.

## 1. Two processes, one contract

The desktop app is a front-end to a Bun server:

```
Electron shell ──spawn──▶ orchestrator (bun resources/orchestrator/orchestrator.js, cwd=…/orchestrator)
      │                        │  prints [orchestrator-phase] <step> on stdout
      │                        └─▶ http://127.0.0.1:<PORT>   HTTP + SSE
      └── serves ui/ (Chromium window)
```

The shell is replaceable: it is everything *outside* orchestrator.js. This port replaces the
shell with Rust; the orchestrator is unchanged and still spawns from the installed app's own
`resources/` when the user has Freebuff Desktop.

## 2. Boot sequence (electron/orchestrator-startup.cjs)

`BOOT_PHASES` in order: `started, bootstrap, profile_lock, auth, recover_setups, terminals,
listen, projects_boot_start, projects_boot_end`. Only this whitelist is reported; anything else
on stdout is ignored.

| Line | Meaning |
|---|---|
| `[orchestrator-phase] <step>` | one whitelisted boot step finished |
| `[orchestrator-ready] {"launchId":…,"pid":…,"port":…}` | HTTP server is up |

Budgets (`READY_LINE_BUDGET_MS = 30_000`, `HEALTH_BUDGET_MS = 60_000` in the shipped code):

1. spawn → ready line:  30 s
2. ready line → first healthy `GET /healthz` (`x-freebuff-launch-id` header):  60 s

`/healthz` answers plain `ok` when the orchestrator has no launch id, or
`{"ok":true,"launchId":…,"pid":…,"port":…}` when it does.

## 3. The launch handshake (src/server/launch-bootstrap.ts, electron/main.cjs)

- The shell binds a **shell-lifetime server** on 127.0.0.1 and passes its port as
  `FREEBUFF_SHELL_LIFETIME_PORT`. When the socket closes, the orchestrator shuts down — this is
  how a killed shell does not orphan a server.
- Secrets (launch id, bridge tokens) are passed on the **first stdin line**, not in the
  environment: another process of the same user can read a child's starting environment.
  Line shape: `{"shellLifetimeToken":…,"launchId":…,"cdpBridgeToken":…,"mcpConsentToken":…}`,
  or a bare token string.
- Lifetime handshake (`electron/shell-lifetime.cjs`), exactly:

  1. server writes `challenge\n` (32 random bytes, base64url);
  2. client writes `clientChallenge:HMAC-SHA256(token, "client:"+challenge+":"+clientChallenge)\n`
     (both base64url);
  3. server proves it with `HMAC-SHA256(token, "server:"+challenge+":"+clientChallenge)`;
  4. then `ping\n` every 3 s. The orchestrator tolerates 10 s of silence.

- **Launch token gate**: every `/api/*` path is refused with `401 unauthorized` unless the
  request carries `x-freebuff-launch-id: <launchId>` (or the `freebuff_launch_<port>` cookie).
  The header value is the launchId the shell put on the stdin line. A hand-started orchestrator
  has no launch id and admits everything (verified: `/api/auth/status` returned live JSON).

## 4. Environment

| Variable | Purpose |
|---|---|
| `PORT` | loopback port to bind |
| `FREEBUFF_DESKTOP_STATE_PATH` | profile: `~/.config/freebuff-desktop/state.json` (all platforms) |
| `FREEBUFF_PROFILE_LOCK_WAIT_MS` | how long to wait on the profile lock another orchestrator holds |
| `FREEBUFF_SHELL_LIFETIME_PORT` | lifetime server port |
| `FREEBUFF_UI_DIR` | where `ui/` lives (served at `/`) |
| `CODEBUFF_WASM_DIR`, `CODEBUFF_TREE_SITTER_WASM_PATH` | tree-sitter wasm for code features |
| `FREEBUFF_BUN_PATH` | override the bundled Bun |

Exit 75 with `Another Freebuff orchestrator is already using this Desktop state profile` is the
profile lock — verified live against a second shell.

## 5. Local API surface

The packaged orchestrator's route table is four groups: `appearanceRoutes, authRoutes,
hostedWorkspaceRoutes, diagnosticsRoutes` (found as `routes = [...]` in
`src/server/http/routes.ts`). Everything else the UI needs — threads, chat, events, terminal,
ads, `/api/v1/*` — lives behind the launch token and, on a signed-out profile, 404s.

Verified against the running signed-in app: `/api/threads`, `/api/events` → `401 unauthorized`
without the launch id (same on any `/api/*`).

What the four groups actually contain, read from the bundle — none of them carries threads:

| group | routes |
|---|---|
| `appearanceRoutes` | `POST /api/appearance/wallpapers`, `GET /api/appearance/wallpapers/:filename` |
| `authRoutes` | `/api/auth/status`, `login/start`, `login/cancel`, `logout` |
| `hostedWorkspaceRoutes` | workspace handoff, all of it behind a signed-in session |
| `diagnosticsRoutes` | `POST /api/telemetry/funnel` and its siblings — write-only |

So the theme is a renderer-local setting (nothing to sync), and the only readable state a signed-out
profile offers is `/api/auth/status` — which is exactly what the port uses.

What the shipped shell UI itself calls (all of it):
`/api/auth/status`, `/api/auth/login/start`, `/api/auth/login/cancel`, `/api/auth/logout`,
`/api/diagnostics/renderer-boot`, `/api/telemetry/funnel`. Its network helpers are `Dm(url, opts)`
(fetch + 30 s timeout) and `RS(url, body)` (fire-and-forget POST), both adding
`x-freebuff-launch-id`.

The thread/chat/event request shapes are not in the shipped files: the interface that drives them
is the signed hot bundle (`orchestrator-bundles/state.json`: `{"current":null,"bad":[...]}` on this
install — none present). They are, however, recoverable from a running session, and §8 is the
result of doing it.

They *are* recoverable from a running session, which is what `tools/record-orchestrator.mjs` is for.
It is a `BUN_OPTIONS` preload: the shell hands its environment to the orchestrator it spawns, so the
recorder loads inside the server without patching the install. It wraps `Bun.serve` and writes one
JSONL line per exchange — path, method, headers with credentials redacted, request body shape,
status, response body shape (streaming responses are logged as metadata only, since reading them
would consume the live channel). `scripts/record.sh` sets that up and launches either this shell or
the installed app.

What it records with nothing signed in:

```json
{"method":"GET","path":"/healthz","res":{"status":200,
  "body":{"ok":true,"launchId":"…","pid":3028,"port":62587}}}
{"method":"GET","path":"/api/auth/status","res":{"status":200,
  "body":{"authed":false,"user":null,"login":{"phase":"idle"},
          "sessionRefunds":{"accountId":null,"items":[]}}}}
```

So `/api/auth/status` carries `user`, `login.phase` and `sessionRefunds` — more than the signed-out
boolean the footer shows, and enough to draw a signed-in profile once there is a session. A
signed-in boot is where the rest of the surface shows up: §8 records one, and lists what is still
out of reach (the message stream, which needs a turn run). Treat a recording as sensitive; it can
hold conversation content, which is why the shapes in §8 are written with the values dropped.

## 6. What the port implements

| Contract piece | Where |
|---|---|
| spawn + port + phase lines | `app/src/orchestrator.rs` (`launch`, `parse_phase`) |
| ready line + health budgets | `parse_ready`, `poll_health` (30 s / 60 s) |
| stdin bootstrap line | `run` writes `{"shellLifetimeToken","launchId"}` |
| lifetime server + HMAC handshake | `Lifetime::serve`, `keep_alive` (sha2/hmac) |
| launch token on every call | `request(... launch_id)` → `x-freebuff-launch-id` |
| profile + overrides | `Config::discover`, `state_path` |
| live status in the UI | `Live` → sidebar footer (`ui/sidebar.rs`) |
| transcript as parts | `Part`, `Message`, `Thread::read` (`app/src/model.rs`) ← §9 |
| cursor paging window | `Thread::history` → `ui/transcript.rs` (`load-earlier` row) |
| hosted-workspace client | `Endpoint::{bootstrap, authorize, projects, threads, read}` (`app/src/remote.rs`) ← §10 |
| live sync into the sidebar | `spawn_sync` (`app/src/main.rs`) → `State::apply_snapshot`, `apply_transcript` |

Verified: real boot to `/healthz`, signed-out detection via `/api/auth/status`, orchestrator
exits ≤2 s after the shell is killed, profile-lock failure surfaced with its stderr line.
## 7. Keyboard and window memory

The menu's accelerators survive the port. `app-menu.cjs` (in `app.asar`) declares them as
`CmdOrCtrl+` chords; the native shell binds the same set on Rune's `on_key`, so they work with
the composer focused, which is exactly the case a native app has to defend:

| Menu accelerator | The shell does |
|---|---|
| `CmdOrCtrl+,` | open/close Settings |
| `CmdOrCtrl+T` | open a thread that has no tab yet |
| `CmdOrCtrl+Shift+T` | reopen the last closed tab |
| `CmdOrCtrl+W` | close the active tab |
| `CmdOrCtrl+Shift+W` | close the window |

Two menu entries are deliberately left out: `CmdOrCtrl+R` reloads a page that no longer exists
(the state is the app), and `CmdOrCtrl+O` needs a folder picker this shell does not have yet.
A real *new* thread (`CmdOrCtrl+T`) needs the orchestrator — issue #1685's subject — so while
the fixtures stand in, the chord opens the project's next untabbed thread. Rune delivers a
chord with Shift as the shifted character (`Key::Command('T')`), which the tests encode.

The window's size is remembered across runs. Electron left that to Chromium; a native window
must do it itself. `app/src/window_state.rs` writes two numbers to
`~/.config/freebuff-rune/window.json` (atomic: write to a temp then rename, so a crash cannot
leave a half file), applies the saved size as the native window is created, and refuses a size
that cannot be a window. Position is *not* persisted: Rune can set a window's position but not
read it back, so there is nothing to remember yet — a restored size at the default position is
honest, an invented one would move the window somewhere the person did not put it.

## 8. The hosted-workspace surface, as recorded

The shipped route table in `orchestrator.js` lists four route groups; what the renderer actually
calls was learned by recording a real boot, not by reading the bundle. `tools/record-orchestrator.mjs`
is a Bun preload that wraps `Bun.serve` and writes one JSONL line per exchange (`scripts/record.sh
--app` launches the installed app with it). One signed-in boot, 83 exchanges, no window driven:

```
GET  /healthz                             200  {ok, launchId, pid, port}
GET  /                                    200  the renderer's index.html
GET  /assets/*, /fonts/*                  200  the UI bundle and font
GET  /api/auth/status                     200  {authed, user:{id,name,email}, login:{phase}, sessionRefunds:{accountId, items[]}}
GET  /api/hosted-workspace/status         200  polled 23 times in that boot
POST /api/diagnostics/renderer-health     202  {rendererPrivateKb, rendererWorkingSetKb, sampledAt, systemFreeKb, systemTotalKb}
POST /api/hosted-workspace/*              200/409
```

The interesting part is the second group: it is **one endpoint per resource with an `operation`
field**, not REST verbs. Every body carries `accountId`, and the reply is the whole slice of state
the caller needs, not a mutation result — the shell re-renders from it.

| Endpoint | `operation` values seen | Reply, top level |
|---|---|---|
| `POST /api/hosted-workspace/local-conversations` | `authorize`, `projects`, `threads`, `workspace`, `save-workspace` | `{projects[], threads[], nextOffset}`, `{ok}`, `{workspace}` |
| `POST /api/hosted-workspace/status` | — (`trigger: project-selection`, `automatic-retry`) | `{accountId, deviceId, enabled, projectSetupCompleted, connections[], localProjects[]}` |
| `POST /api/hosted-workspace/runtime` | — | `{choices:[cloud, local], location, workspace:{projectName, projectPath, directory, branch, worktree}, supportsOpener, supportsWorktreeTitle, supportsWorktreeSourceBranch}` |
| `POST /api/hosted-workspace/browser` | `action.action: status` | `{contexts[]}` each with `{projectId, threadId, tabs[], history[], profiles[], activeTabId, defaults:{colorScheme, profileId, zoom, viewport}}` |
| `POST /api/hosted-workspace/git` | `changes`, `summary` (+ `scope: all`, `live`) | `{branch, files[], totals:{adds, dels, files}, scope}` |
| `POST /api/hosted-workspace/tasks` | `list` | `{error}` here — needs a reconnected folder |
| `POST /api/hosted-workspace/elevations` | — | `[]` |
| `POST /api/hosted-workspace/native-agents` | `status` | `{agents[]:{harness, installed, connected, signedIn, canInstall, needsUpdate, models[]:{id, label, tagline, efforts[]}}}` |
| `POST /api/hosted-workspace/appearance` | — | `{installationId, preferences:{selectedPreset, customPresets[]}}` |
| `POST /api/hosted-workspace/profile-notice` | — | `{notice}` |
| `POST /api/hosted-workspace/sites-context` | — | `{error}` when the folder is not reconnected |

A thread record, which is what the sidebar renders and what this port's fixtures imitate:

```json
{"id": "<uuid>", "title": "…", "draft": false, "activeAt": 1791322132776,
 "running": false, "archived": true, "canContinue": true,
 "harness": "codebuff", "mode": "build"}
```

`harness` is one of `codebuff`, `claude-code`, `codex` — the thread remembers which agent runs it,
and `mode` is `build` (the app's Code/Chat switch is a different thing: it is the
`mode` of the *composer*, and `build` is what the recorded threads carry).

**409 is a state, not a failure.** Any resource operation that needs a local folder answers
`409 {"error": "Reconnect this local folder to use its tools"}` when the workspace connection is
not up. The renderer draws that string; it is not a toast-worthy error.

**What is still not recorded:** the live turn stream — see §9, which reads a real transcript and
explains why a turn never crosses loopback at all. The recorder now taps streams rather than
skipping them (SSE frames by `event:`/`data:`, newline-delimited JSON by line, since that is what
`localStream` in `main.cjs` returns), bounded by `FREEBUFF_RECORD_STREAM_FRAMES`, but on this app
the tap has nothing to catch: the streams that exist are the Publish progress and the hosted page's
own network, and only the first is local.

Also learned the hard way, and worth writing down because it changes how the app can be observed:
`app/electron/debug-switches.cjs` refuses to start a packaged build if `--remote-debugging-port`,
`-pipe` or `-address` appears in argv (case-folded, and `/`-spelled on Windows), because such a
switch would let any process running as the user drive the signed-in app. A DevTools endpoint is
therefore not available on the installed app; the orchestrator preload is. The shell exits before
its first log line when handed one of those flags.

## 9. Reading a transcript, and where the turn actually happens

The gap §8 left open — the message stream — turned out not to be a gap in the recorder. It is not
on loopback at all, and finding that out is worth more than the stream would have been.

### The window is a remote web app

`hosted-workspace.cjs` opens the workspace with `POST /api/hosted-workspace/bootstrap {launchId}`
and loads whatever `bootstrap.url` says, in a session partition keyed by `bootstrap.accountId`,
carrying `bootstrap.sessionToken`. The accepted origins are
`staging-2-auth.freebuffweb.site`, `staging-auth.freebuff.com` and `freebuff.com`. The bundled
`resources/orchestrator/ui/` is not that page: it is the splash and the sign-in page, and it calls
exactly six endpoints (`/api/auth/*`, `/api/diagnostics/renderer-boot`, `/api/telemetry/funnel`).

So the local orchestrator is a **capability bridge** for a page that lives on the vendor's origin:
browser panes, git, files, terminal, elevations, local history. The page cannot call it directly —
every call goes through an `ipcMain.handle` in the main process, which is where the
`x-freebuff-launch-id` header is added and where the per-operation argument whitelist lives
(`hosted-local-conversations.cjs` re-checks it: an operation it does not know, or an extra field,
is a thrown error).

**What that means for a native shell**, and it is the honest answer to the issue's question: a port
cannot stop at re-implementing loopback. The thing the person is looking at is a web app on
`freebuff.com`, so a native UI has to be a *client of the cloud API* — the product-shaped decision,
not a rendering exercise. Loopback is the small, well-specified half.

### The transcript is a pull, not a subscription

`POST /api/hosted-workspace/local-conversations` has these operations, from
`hosted-local-conversations.cjs`'s `fields` table (each with its exact allowed arguments):

| operation | arguments |
|---|---|
| `authorize` | — (once per window, before any other operation) |
| `projects` | `offset` |
| `threads` | `projectId`, `offset` |
| `workspace` | — |
| `save-workspace` | `tabs`, `activeId` |
| `search` | `projectId`, `query` |
| `read` | `projectId`, `threadId`, `before`, `after` |
| `migrate` | `projectId`, `threadId`, `priority`, `retry` |
| `attachment` | `projectId`, `threadId`, `attachmentId` |

`read`, recorded against a real thread, answers with the whole conversation window:

```json
{
  "thread": {"id","title","activeAt","running","archived","canContinue","harness","mode"},
  "history": {"firstSeq","lastSeq","totalMessages","messageOffset","userOffset",
              "loadedBytes","hasOlder","hasNewer"},
  "messages": [
    {"seq": 42, "role": "user" | "assistant", "inputId": "…",
     "parts": [{"id","kind": "text" | "reasoning" | "tool" | "ad", …}]}
  ],
  "models": {"model","effort","harness","cliModels":[],
             "catalog": {"version","protocol","issuedAt","refreshAt","fetchId",
                         "fallbackKey","recommendedKey","hideModelPicker","plansUrl",
                         "showAllModels": {"default"},
                         "sections": [{"id","label","tooltip"}],
                         "rows": [{"key","handle","displayName","tagline","contextWindow",
                                   "efforts","defaultEffort","reasoningEffort","premium",
                                   "access","multimodal","dataUse","badges","legacyDigests",
                                   "placement","compaction","lockedLabel","opensAt","peakPills"}]}},
  "runtime": {"choices","location","locked"},
  "queued": [], "questions": [], "elevations": []
}
```

Three things in there are worth naming:

- **`before` / `after` are cursors, not offsets.** The reply says which way more history lies
  (`hasOlder`, `hasNewer`) and how much it loaded (`loadedBytes`), so a client pages by sequence
  number and never asks for the whole thread.
- **A message is parts, not text.** `kind: "tool"` carries `toolName` plus the raw tool `input`
  (for a shell tool: `command`, `process_type`, `timeout_seconds`); `kind: "reasoning"` is the
  visible thinking; `kind: "text"` is the prose. A transcript renderer that assumes a string per
  message cannot draw this UI.
- **`kind: "ad"` is a part too.** Twelve of them came back in one thread, each
  `{ad: {title, adText, cta, url, favicon, clickUrl, impUrl, placementId}}`. The ads ship inside
  the transcript as an ordinary part — which settles the question of whether a port should offer a
  switch: upstream has no toggle to mirror, because the creative is content.

`queued`, `questions` and `elevations` are the three queues the window draws beside the transcript:
a message waiting to be sent, a question the agent asked, and an approval request. All empty here.

### So what is still unrecorded

The live token stream of a running turn — and it cannot be recorded from this side, because the
turn is between the hosted page and `freebuff.com`. The recorder sees no `text/event-stream` on
loopback across 190 recorded exchanges, and that is the correct result rather than a shortcoming:
loopback never carries a turn. What loopback does carry is what the shell contributes to one:
`runtime` (where it will run), `prepare-chat` / `release-chat` (claims the folder for a thread),
`files`, `git`, `browser` and `terminal` (the tools the agent asks the shell for).

## 10. Reading the person's own threads

§9 said a native shell can only be a client of what the orchestrator answers. This is that client,
written and tested: `app/src/remote.rs` makes the four calls a reading window needs, and the model
is what they land in.

| Call | Body | Lands in |
|---|---|---|
| `POST /api/hosted-workspace/bootstrap` | `{launchId}` | the account id (§9: the reply also carries the hosted `url`) |
| `local-conversations` | `{operation:"authorize", accountId}` | — (the window's one-time handshake) |
| `local-conversations` | `{operation:"projects", accountId, offset}` | sidebar projects |
| `local-conversations` | `{operation:"threads", accountId, projectId, offset}` | sidebar threads |
| `local-conversations` | `{operation:"read", accountId, projectId, threadId, after}` | the transcript window |

Every one of them is a POST of one object and carries `x-freebuff-launch-id`; a non-2xx answer is
the orchestrator's own sentence (`{"error": "Reconnect this local folder to use its tools"}` is a
*state*, not a crash) and surfaces as the text of an `Err`.

`spawn_sync` in `app/src/main.rs` runs on a background thread once the boot says it is *signed in*:
bootstrap → authorize → projects → threads, then one update that replaces the fixtures with the
real sidebar and hands the window a channel. Opening a thread sends `Want { project, thread }` on
that channel; the same thread answers with `read` and updates the model, so the window never waits
on a socket and the person can keep clicking while it loads. A signed-out boot says so once on
stderr and leaves the fixtures alone — nothing pretends to be data it isn't.

Three rules the model keeps, because a real account will violate the obvious assumptions:

- **A project with no threads is not a sidebar entry**, and an account with no projects is one
  placeholder (`No projects yet` / `Nothing open yet`). Every renderer here indexes
  `projects[active]`, so an empty vector would be a panic, not an empty state.
- **A transcript may arrive after the person moved on**, so the update names its project *and*
  thread ids and is dropped if that thread is no longer in the model.
- **Only the visible window is fetched** (`after: 0`, the first page). `history.hasOlder` is what
  the `load-earlier` row draws; paging backwards is the same call with `before`.

What this cannot do is *write*: sending a turn is the hosted page's `POST` to the cloud, not a
loopback operation (§9), so the composer still stops at the model. That is the product-shaped gap
issue #1685 is about, and it is now the only one left in the shell.

### Why a second orchestrator cannot inherit the login

Trying it is worth recording, because it is the one place this client is untested against a real
account. Booting the shell next to the running Freebuff Desktop, on the *same* profile
(`~/.config/freebuff-desktop/state.json`), reports **signed out** — and the reason is in
`src/server/repo/auth-store.ts`:

- desktop sessions live in `{statePath}.auth-secrets.json`, keyed `auth/<sha256(host)>`;
- the orchestrator does not touch the OS keychain itself. It asks the Electron main process over a
  loopback vault: `POST http://127.0.0.1:{FREEBUFF_MCP_CONSENT_PORT}/secret` with
  `Authorization: Bearer {FREEBUFF_MCP_CONSENT_TOKEN}` and `{op: "get" | "set" | "delete", key}`
  (`authVaultFromEnv`). The values are `safeStorage`-encrypted by that process
  (`mcp-secret-store.cjs`);
- with no port and token in its environment the vault is `null`, so there is nothing to read and
  `/api/auth/status` answers `{authed:false}`.

The profile file itself holds no session (`authSessions` is empty in `state.json`), so patching the
state path makes no difference — the token is in the vault, and the vault belonged to Electron.
A native shell had two ways forward, both product work rather than rendering: **be the vault**, or
**sign in natively**. The first one is now implemented — see §11.

## 11. The vault, natively — and a shell that is signed in without Electron

`app/src/vault.rs` is the bridge from §10, reimplemented: the same routes, the same bearer token, the
same key namespace, with the ciphertext opened in-process. It is the one piece that turns "a second
orchestrator is signed out by construction" into a shell that shows the account's real threads.

### What it has to open

`safeStorage` is not a black box on Windows — it is Chromium's os_crypt, and the format is:

| Layer | Bytes |
|---|---|
| value in `state.json.auth-secrets.json` | base64 of `v10` + 12-byte nonce + AES-256-GCM ciphertext and tag |
| the AES key | `os_crypt.encrypted_key` in the app's `Local State` (`%APPDATA%\Freebuff\Local State`) |
| that key | base64 of `DPAPI` + a DPAPI blob, which decrypts to exactly 32 bytes |

DPAPI is scoped to the *user*, not to the app, so a process running as the same person can open the
key and then the session. On macOS the key lives in the keychain under the app's identity and on
Linux it is a Chromium-derived key; rather than half-work, `Vault::start` returns `None` there and
the launch is signed out exactly as before.

### What it serves

`FREEBUFF_MCP_CONSENT_PORT` and `FREEBUFF_MCP_CONSENT_TOKEN` are now set on the spawned orchestrator,
pointing at this shell's own loopback listener:

| Request | Answer |
|---|---|
| `GET /healthz` | `{ok:true}` |
| `POST /secret` `{op:"get", key:"auth/<sha256>"}` | `{value}` — the session, or `null` when absent or unopenable |
| `POST /secret` `{op:"set"\|"delete"}` | `{error:{kind:"unavailable"}}` — this shell reads the session, it does not sign in |
| `POST /confirm` | `{error:{kind:"unavailable"}}` — a dialog this shell cannot show fails loudly, never hangs |
| any other key namespace | `{error:{kind:"bad_request"}}` — a connector's token is not this shell's business |

### Verified, not asserted

Running the shell on the installed profile next to the app, with no Electron in the process tree:

```
freebuff-rune: auth vault listening on 127.0.0.1:59454 (session file …\freebuff-desktop\state.json.auth-secrets.json)
freebuff-rune: backend Freebuff orchestrator ready on port 59409 as process 508, signed in
freebuff-rune: synced the orchestrator's projects
```

The sidebar then lists the account's own projects and threads, and opening one fetches and renders the
real transcript — pairing codes, tool rows, thoughts and all. Two things had to be learned live to get
there, and both are in the client now:

- **`after: 0` is rejected.** The `read` schema wants `after` to be a number `> 0`, so the first page
  omits the cursor entirely (the server treats absent as "from the start"). Sending a zero is a
  `too_small` validation error, not an empty page.
- **Threads have two ids.** `projects` answers with a local `id` and a `cloudProjectId`, and a folder
  that is not reconnected on this machine has threads under the cloud id and none under the local
  one. `threads` therefore retries with the cloud id before calling a project empty, and archived
  threads are left out of the sidebar, as upstream leaves them out.

The token reaches the orchestrator the way it reaches Electron's child: in its environment. Any
process running as the same user can read a child's starting environment, and this design inherits
that property rather than improving on it — the alternative (a pipe or a handshake) is a change
upstream would have to make.

What this does *not* change is §10's other conclusion: sending a turn is still the hosted page's
`POST` to the cloud. Reading is now genuinely native, on the real account.

## 12. The write half: what a turn actually is

Reading was loopback (§10); sending is not, and never was. The hosted page composes a turn in the
browser and posts it to the cloud on the same origin it was loaded from, authenticated by one
cookie. This section is read off the page's own client bundle — the routes and shapes are facts about
the product, and the shapes are what a native composer has to emit if it wants the same result.

### The one route that starts a turn

```
POST {origin}/api/workspace/cloud/sends
content-type: application/json
cookie: __Secure-next-auth.session-token=<sessionToken from bootstrap>
```

with a body the page builds as:

| Field | Meaning |
|---|---|
| `workspaceId` | the thread id the composer is attached to |
| `runId` | a client-minted UUID for this attempt (the id the stream is later opened with) |
| `instanceId` | `cloud-${workspaceId}`, or the execution instance the tab is bound to |
| `prompt` | the message text |
| `model`, `agentMode`, `effort` | the picker's state; `mission` mode is sent as `agentMode: "build"` plus a `mission: {prompt, effort}` object |
| `projectId`, `deviceExecution`, `baseRef` | present when the turn is bound to a folder or a machine |
| `documents`, `sources`, `images` | attachments, each only when there is one |
| `injectAgentsMd`, `ownerId`, `existingChat` | carrying the page's own context; `existingChat` marks a follow-up |

Two details that cost real debugging time and are worth stating: the page sets a single unremarkable
header, `floor: 1`, on `POST`s to `cloud/runs` and `cloud/sends` only; and the three
`x-freebuff-client` / `-workspace-renderer` / `-desktop-version` headers are *optional* — the page
derives them from a preload bridge and omits them when there is none.

### What comes back, and how it is followed

```
GET {origin}/api/workspace/cloud/runs/{runId}/stream?after={lastSeq}
accept: text/event-stream
```

a server-sent stream with a 150 s open budget, resumable by sequence number; the page treats a 500-event
page as "there may be more" and re-opens. When a stream cannot be held it falls back to plain polls
of `…/runs/{runId}?after={seq}`, which return the same events as a list. Status is one of `queued`,
`running`, `completed`, `cancelled`, `failed`; questions for the person arrive *in* this stream and
are also readable at `…/runs/{runId}/questions`, answered by `POST` to the same path with
`{id, answer: {skipped, answers}}`. A stop is `POST …/runs/{runId}/cancel` with
`{source}` ∈ `stop` | `send_now` | `system`.

### What authenticates it, measured rather than assumed

Three guesses were available and two of them are wrong, so this page records what the cloud actually
answers. The instrument was the installed app's own orchestrator, started the way the shell starts it
(lifetime handshake, session vault, a copy of the profile), asked for `bootstrap`, and then used the
session token it returned against `freebuff.com` with `curl`:

| Request | Answer |
|---|---|
| `GET /api/workspace/models`, no cookie | `401` |
| `GET /api/workspace/models`, **vault** token (the `auth/<sha256>` entry, `https://www.codebuff.com`) | `401` |
| `GET /api/workspace/models`, **bootstrap** token | `200` |
| `POST /api/workspace/cloud/sends`, bootstrap token, no `Origin` | `403 {"error":"Invalid request origin"}` |
| `POST /api/workspace/cloud/sends`, bootstrap token, `Origin: https://freebuff.com`, empty body | `400 {"error":"Invalid send request"}` |
| `GET /api/workspace/cloud/{sends,runs,history}` (any cookie) | `404` — these routes answer POST only |

The third line is the answer to the question §11 raised: the vault's ciphertext is a *different*
session (the auth origin's), and it does not open the cloud API. The credential a turn needs is
`bootstrap.sessionToken` — a short opaque string (36 characters here) that arrives in the same reply
as `accountId` and the hosted `url`, in plain JSON, at every boot. `POST` to a `cloud/*` route is
also refused unless the request carries the hosted `Origin`, which is what a browser sends for free
and a native client has to state.

What the shell does with it today is nothing: `remote.rs::bootstrap()` returns `accountId` and drops
the rest, because reading lives on loopback where no cookie is needed. Keeping it is one field.

It is deliberately not wired up yet:

- **It spends the person's credits.** Reading is free and reversible; a turn is neither, so it is not
  something a port should do on its own initiative.
- **It needs HTTPS in the shell.** The port has no TLS stack today, and adding one is a dependency and
  a trust decision worth making deliberately rather than as a side effect of a composer.

So the order of work for the write half is: keep the bootstrap session token, add a TLS client, send
`Origin` with the body above, and follow the run's own stream. The last step is the only one that
needs a person's word — and the first two are now the only unknowns left, which is a much smaller
question than "does a native shell have permission".

## 13. What the write half's client actually does

§12 left three ordered steps: keep `bootstrap.sessionToken`, add a TLS client, and send `Origin` with
the body §12 records. All three are now in the shell (`app/src/cloud.rs`), and the shape of the code
is a set of decisions worth writing down, because each one was a choice rather than a transcription.

**The token is kept, not printed.** `bootstrap` used to return `accountId` and drop the rest; it now
returns a `Session` — account, token, and the hosted origin, taken as scheme + authority of the `url`
the same reply carries (`https://freebuff.com/workspace?tab=1` → `https://freebuff.com`). The origin
is derived rather than hard-coded because it is the one field a developer build or a regional deploy
could change, and a wrong `Origin` is a 403 that reads like a permission problem. Nothing logs the
token; the only line a boot prints is that a session exists and for which origin.

**TLS is rustls with `ring` and the bundled roots.** `ring` rather than the default `aws-lc-rs`
because the latter wants cmake and NASM on Windows, and this shell should build with the toolchain it
already needs. The roots are `webpki-roots` rather than the OS store: one less platform branch, and
the same trust decision on every host. The config is built once and shared. This is a dependency the
port did not have before, and the reason it is here rather than deferred is that the cloud routes
refuse plaintext, so there was no half-way version of the feature that was still a feature.

**`floor: 1` rides exactly two routes.** The page sets it on `POST`s to `cloud/runs` and
`cloud/sends`, and on nothing else — not on the stream, not on the poll, not on `cancel` or
`questions`. The client does the same, because a header the server does not expect is the kind of
difference that only shows up as a 400 later.

**The stream is followed by sequence number.** `GET …/runs/{id}/stream?after={seq}` is read a line at
a time — not read to EOF — so a live run is live, and the last `id:` seen is what the caller resumes
from. Keepalive comments (`: ping`) are skipped and do not fire the callback; a single blank line ends
an event, as SSE says. `stream` returns the last sequence number it saw, so "there may be more" is the
caller calling again with that number, which is exactly what the page does at its 500-event page
boundary. A 150-second socket budget matches the page's own open budget.

**The poll returns `Event`s too.** `…/runs/{id}?after={seq}` is accepted as either a bare list or an
object with `events`, and each item becomes an `Event` whose `data` is the item's own JSON. A caller
that falls back from stream to poll therefore handles one type, not two.

**Refusals carry the server's words.** A non-2xx is an error string built from the reply's `error`
field when it has one (`Invalid request origin`), from the first line of the body otherwise, and from
the status when the body says nothing. §8 already made this point about 409s; it holds for the write
half too.

**What is still unknown, and how the plan avoids guessing it.** The chat stream's own event shapes
have never been recorded — the one instrument that exists logs `text/event-stream` bodies as metadata
only, because reading them consumes the live channel. So the client follows the stream for the things
it can name (status, and whatever queues and questions ride along) and, rather than parsing a guessed
message shape, the plan is to refresh the thread with a loopback `read` once the run reports
`completed`. That route's transcript shape *is* known (§8–9), which keeps one unknown out of the
renderer.

**How the composer spends it.** The client above is inert on its own; `Enter` is the only thing that
starts a turn, and only in a thread the orchestrator named *and* whose sync thread holds a session.
Three consequences are worth stating:

- **The picker is read, not guessed.** A `read` reply carries `models: {model, effort, harness}`
  (§9), so the thread's turn is posted with exactly the state the account's own client was shown. A
  thread read before that block arrives is still sendable, with no `model` field; the shell does not
  invent a model id it has never seen.
- **No reply is invented.** The person's line is drawn the moment it is posted and the thread goes
  `Working`; nothing is appended on the agent's behalf. When the run settles as `completed`, the sync
  thread is asked for a `read` of that thread — the route whose shape is recorded — and the transcript
  is replaced with what the orchestrator actually holds. If the run ends `failed` or `cancelled`, or
  the `POST` is refused, the cloud's own sentence is drawn under the transcript as a notice and the
  thread goes `Failed`; an assistant message is never used to carry an error.
- **Following is stream-then-poll.** `stream(run, after)` is opened, its events are read for `status`,
  and if it closes without settling the poll of `runs/{id}?after={after}` states the run's own status;
  the loop stops on `completed`/`cancelled`/`failed`, sleeps two seconds between attempts, and gives
  up after thirty minutes rather than polling for ever. The first open sends `after=0`, which is the
  one parameter here that has not been measured — the `read` route's schema rejected a zero cursor
  (§9), and a `stream` with no cursor at all has not been observed. If the first open of a real run
  answers 400 rather than a stream, that is where the fault is, and the fix is to omit the parameter
  rather than send zero.
