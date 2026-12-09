# hacx in Claude and ChatGPT

hacx reaches AI assistants three ways. All three give the same tools (`hx_explore`, `hx_code`, `hx_edit`, `hx_commit`, …); they differ in where the code lives and who can use it.

| | Where it runs | Works in | For |
|---|---|---|---|
| **Claude Desktop extension** (`hacx-<version>-<platform>.mcpb`) | your computer | Claude Desktop | one person, projects on their disk |
| **Hub connector** (`https://your-hub/mcp`) | your team's hub | claude.ai (web, desktop, mobile), ChatGPT, any MCP client that speaks OAuth | a team, repositories on the hub |
| **`hx mcp`** (stdio) | your computer | Claude Code, Cursor, any MCP client | coding agents in a project folder |

Neither Anthropic nor OpenAI hosts connector code: a connector is a URL they call. The hub connector runs on the hub you already self-host; nothing new to operate.

## 1. Claude Desktop extension

Each release has a `.mcpb` file per platform. Double-click it (or drag it onto Claude Desktop's *Settings → Extensions*), pick the folders to work on, done.

- A folder is a project (a hacx or git repository) or a folder of projects, one level deep. With several projects, every tool takes a `project` argument, and `hx_projects` lists them.
- Git repositories are followed automatically: hacx reads their history and keeps git up to date with commits made through it.
- Nothing leaves your computer.

Build one yourself: `cargo build --release -p hx-cli` then `python scripts/mcpb.py target/release 0.1.0 hacx.mcpb`.

The same works for any stdio client: `hx mcp --project ~/code` serves every repository under `~/code`.

## 2. Hub connector

### Turn it on (hub admin)

The hub must be reachable over HTTPS at a public address, because Claude's and OpenAI's servers make the calls. Either:

- a domain with TLS: `hxhub serve --listen 0.0.0.0:443 --tls-cert fullchain.pem --tls-key privkey.pem --public-url https://hub.example.com`, or
- TLS at a reverse proxy (Caddy, nginx) in front of `hxhub serve --public-url https://hub.example.com`, or
- a tunnel (Cloudflare Tunnel, Tailscale Funnel, ngrok) to `127.0.0.1:7420`, with `--public-url` set to the tunnel's address.

`--public-url` (or `HXHUB_PUBLIC_URL`) turns the connector on; without it `/mcp` and the OAuth endpoints answer 404. The hub runs the `hx` binary for tools: it looks next to `hxhub`, then on `PATH` (or set `HXHUB_HX`). Release archives ship both together.

People sign in with their hub token, so everyone who should use the connector needs a hub user: `hxhub user add alice` (add `--publisher` to let them publish checkpoints).

### Add it (each person)

- **Claude** (claude.ai or Claude Desktop): *Settings → Connectors → Add custom connector*, URL `https://hub.example.com/mcp`. On Team and Enterprise plans an owner adds it for the organization first.
- **ChatGPT**: *Settings → Apps & Connectors → Advanced → Developer mode*, then *Create*, URL `https://hub.example.com/mcp`, authentication *OAuth*.

Either opens the hub's sign-in page: paste your hub token once and press *Allow*. The assistant gets its own sign-in (a one-hour access token, renewed with a 30-day refresh token); your hub token is checked on the hub and never given to it.

### What the assistant can do

- **Read**: `hx_projects` (the hub's repositories), `hx_explore`, `hx_code`, `hx_grep`, `hx_log`, `hx_show`, `hx_diff`, `hx_why`, `hx_origin`, `hx_memory`, …
- **Change**: each conversation gets its own lane per repository (branch `lane/mcp-<user>-<id>`), made at its first call. `hx_edit` and `hx_commit` work there, never on a shared branch directly. Commits carry the hub user's name.
- **Land**: `hx_land` merges the branch the lane started from (usually `main`) into the lane if it moved, then fast-forwards that branch to the lane. It takes the hub's ref lock, exactly like a push, so it never overwrites anyone's work. Teammates get it with `hx fetch`.
- **Publish**: `hx_checkpoint` publishes the branch to GitHub/GitLab as one checkpoint (see [CHECKPOINTS.md](CHECKPOINTS.md)), only for users with the publisher role; `dry_run` previews and `list` shows the timeline and open pull/merge requests. If work reached GitHub another way it says so, and the assistant merges `github/main` in its lane, lands, and publishes again.

### Security

- OAuth 2.1 authorization code flow with PKCE (S256 only) and dynamic client registration; metadata at `/.well-known/oauth-protected-resource` and `/.well-known/oauth-authorization-server`. Redirect URIs must be HTTPS (or `http://localhost` for local tools), and the consent page shows where it will send you.
- Authorization codes last 10 minutes and work once. Refresh tokens rotate: using one spends it and the access token issued with it.
- Revoking: issue the person a new hub token (`hxhub user add alice` again) or remove them (`hxhub user rm alice`). Every connector sign-in of theirs stops working at the next call.
- Tokens are stored hashed (BLAKE3) in `<data>/connector/tokens.json`.
- The consent page can't be framed (`X-Frame-Options: DENY`, CSP `frame-ancestors 'none'`) and is never cached.
- Requests from a browser page on `localhost` are refused unless the hub itself is on localhost (DNS rebinding).
- Tools that take directories or write outside the repository (`workspace`, `hx_patch`, `hx_lane`, `hx_switch`, `hx_watch`) are not offered remotely, and path arguments must be relative and stay inside the repository.
- Any hub user can read and change every repository on the hub, as with `hx push`; the hub has no per-repository permissions yet.

### Housekeeping

Sessions idle for a day are forgotten. Their lanes are removed when nobody committed to them; a lane with unlanded commits stays (and its branch is visible to everyone with `hx fetch`), so no work is lost.

### Testing a hub

`hxhub serve --public-url http://127.0.0.1:7420` turns the connector on locally (plain HTTP is accepted only for localhost). The MCP Inspector (`npx @modelcontextprotocol/inspector`) can then connect to `http://127.0.0.1:7420/mcp` and walk through the sign-in.

Tests: unit tests in `crates/hx-hub/src/connector.rs` (PKCE, redirect URIs, path arguments, origins, escaping). End to end (by hand, with a script acting as Claude/ChatGPT): discovery, registration, consent with right and wrong tokens, PKCE, single-use codes, refresh rotation and revocation, sessions, tool list filtering, refusing paths outside the repository, edit → commit → land → publish, and resolving drift by merging `github/main`.
