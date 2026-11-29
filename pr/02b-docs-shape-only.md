# The desktop orchestrator's shell contract

The desktop app is a shell around a local HTTP server. The shell starts it, keeps it alive and talks
to it; the server — a Bun process shipped with the desktop build — holds projects, threads and
sessions. This document is the observable contract of that boundary, recovered from a shipped
install, so that another client (a test harness, a native shell, an automation script) can drive the
same server without re-deriving it.

Nothing here is private: it is the shape of a loopback interface, not any user's data. Two constants
are named below where a client cannot behave correctly without them; everything else is shape, which
is the part that has held across the releases checked so far. The numbers themselves are in the
shipped code, one grep away, and a client should take them from the build it is actually talking to.

## The two-process shape

```
shell ──spawn──▶ bun resources/orchestrator/orchestrator.js   (cwd = …/orchestrator)
  │                  │  stdout = boot progress lines
  │                  └─▶ http://127.0.0.1:<PORT>   (Bun.serve, host 127.0.0.1)
  └── owns the lifetime socket; the server stops when it closes
```

The shell picks a free loopback port and passes it as `PORT`. The server binds `127.0.0.1` only.

One exception to that entry point: when the shell has a downloaded *hot bundle* to run, it launches
`orchestrator-loader.mjs` instead (see below).

## Boot progress on stdout

One whitelisted phase per step, and nothing else on stdout is meaningful:

```
[orchestrator-phase] <phase>
```

Nine phases, in order: `started, bootstrap, profile_lock, auth, recover_setups, terminals, listen,
projects_boot_start, projects_boot_end`.

When the HTTP server is up:

```
[orchestrator-ready] {"launchId":…,"pid":…,"port":…}
```

Two budgets govern the wait: spawn → ready line, and ready line → the first healthy `GET /healthz`.
Both live in the shell's startup module as named constants; a client that copies the numbers into
its own source will silently drift from them, so read them from the build when the value matters.

## Secrets: the stdin bootstrap line

Launch secrets are **not** in the environment, because any process of the same user can read a
child's starting environment. They ride the first stdin line:

```json
{"shellLifetimeToken":"…","launchId":"…","cdpBridgeToken":null,"mcpConsentToken":null}
```

A bare token string is accepted as the lifetime token alone.

## Lifetime: how a dead shell takes its server down

The server is told to be shell-managed via `FREEBUFF_SHELL_LIFETIME_PORT`; when set, it shuts down
once the socket closes, so a killed shell cannot orphan a server. To keep a foreign process from
holding the server hostage, the socket is challenged:

1. server writes `challenge\n` (random bytes, base64url);
2. client answers `clientChallenge:HMAC-SHA256(token, "client:"+challenge+":"+clientChallenge)`;
3. server replies `HMAC-SHA256(token, "server:"+challenge+":"+clientChallenge)`;
4. then the client pings on a short interval; the server tolerates a few missed pings before closing.

## The gates on every request

Three checks run before a route does, and each answers `{"error": …}`, so a client can tell which one
it hit.

**1. Host.** `Host` must name a loopback host — `127.0.0.1`, `localhost` or `::1` — and carry the
server's port. Otherwise `403 {"error":"forbidden host"}`. This applies to `/healthz` too, so
`Host: 127.0.0.1` without the port is refused with the socket already connected.

**2. Origin.** `/api/*` allows a **missing** `Origin` — which is what a native client sends — but a
present one must be a loopback origin of this server (or a dev-UI origin the shell named), and a
present `Sec-Fetch-Site` must be `same-origin` or `none`. Otherwise `403 {"error":"forbidden
origin"}`. A native client should therefore not send `Origin` to the local server at all. The hosted
cloud API is the opposite case: it requires its own `Origin`.

**3. Launch id.** Every `/api/*` path is refused with `401 {"error":"invalid launch id"}` unless the
request carries `x-freebuff-launch-id: <launchId>` (the value from the bootstrap line) or the
`freebuff_launch_<port>` cookie. A server started with no launch id admits everything.

`/healthz` sits between the two: it takes the Host gate, and when a launch id exists it also wants
the header. It answers plain `ok` only on a server with no launch id — a health check that passes
without the header is a signed-out server, not a healthy one.

## Hot bundles: which server a launch runs

A packaged app can run a downloaded `orchestrator.js` instead of the shipped one, without an app
update:

- the shell offers a bundle folder by setting `FREEBUFF_ORCHESTRATOR_BUNDLE_DIR`, and the launch
  entry becomes `orchestrator-loader.mjs`;
- the bundle carries its own `ui/` as well as its `orchestrator.js`, because the server serves its
  own renderer;
- nothing from a bundle is used unverified: the loader runs the bundle's verified bytes in place of
  the shipped entry, so paths resolved relative to it still come from the signed app;
- the bundle's `ui/` and hashes reach the server through a global, never the environment;
- the loader removes `FREEBUFF_ORCHESTRATOR_BUNDLE_DIR` before the orchestrator starts and logs one
  `[orchestrator-bundle]` line saying which it ran or why it refused — the shell drops a bundle on a
  refusal and never offers it again;
- a bundle declares the shell ABI it expects, so one built for a different shell is rejected rather
  than half-run.

A client that ignores all of this still has a working server — the shipped one. It just will not be
the same server the app is running, which is worth a log line rather than silence.

## Naming the build

`resources/orchestrator/build-info.json` ships beside the server and says which build it is:

```json
{"commitSha":"…","builtAt":"…","apiOrigin":"https://www.codebuff.com","webOrigin":"https://freebuff.com"}
```

A client that logs this at boot makes every future mismatch a fact about a known build instead of a
guess. Nothing in the boot handshake carries a version, so this file is the only place a client can
learn what it is talking to.

## Scope

This documents a boundary that exists today, and it is useful whether or not a native shell is ever
built: a test harness, a diagnostics client or an automation script needs the same facts. Nothing
here argues for a particular shell, and no shell code or server code is required to use it — only the
words above.
