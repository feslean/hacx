# hacx — human-agent collaborative experience

> A version-control layer built for agents first, with a visual cockpit for humans.

Status: **phase 8 done** (2026-12-08). See §8 for what is implemented.

---

## 1. Core position

hacx is a **new version-control system** whose data model is symbol-aware from the ground up. (Decided 2026-12-07.)

- Own storage in `.hacx/`: content-addressed objects (BLAKE3), but the unit of history is a **change** (stable id that survives rewrites, like jj), and trees know about **symbols**, not just files.
- First-class objects alongside commits:
  - **symbol index** (functions, methods, types, macros, headers),
  - **leases** (who is editing which symbol right now),
  - **context marks** (agent checkpoints with summaries),
  - **intents** (what a change is *for*),
  - **build profiles** (tags + macro sets per build).
- Agents and the UI talk to a local daemon.
- **Git bridge** (required, not optional): `hx git import` / `hx git export` / push to a git remote, so GitHub, CI and existing clones keep working. hacx metadata rides along in git notes where possible. Without this bridge adoption is near zero, so it ships in phase 1.
- **Git following is automatic**: any `hx` command, `hxd` or Studio pointed at a git repository adopts it (history imported on first use, with progress) and afterwards picks up every git commit, pull and checkout on its own. `hx git import` exists for importing *other* git repositories or branches.

## 2. Components

```
            ┌───────────── hx (CLI) ─────────────┐
 agents ───►│  JSON-first output, symbol commands │
            └──────────────┬──────────────────────┘
 agents ───► MCP server ───┤
                           ▼
                    hxd (daemon, Rust)
        ┌──────────┬───────────┬────────────┬──────────┐
        │ git core │ symbol    │ lease /    │ fs watch │
        │ (gix)    │ indexer   │ coord bus  │ + live   │
        │          │(tree-sitter│           │  edits   │
        │          │ + clangd) │            │          │
        └──────────┴───────────┴────────────┴──────────┘
                           │ WebSocket + HTTP
                           ▼
                 hacx Studio (human UI)
          web app, optionally wrapped in Tauri
```

| Piece | Tech (proposed) | Role |
|---|---|---|
| `hx` CLI | Rust | Thin client; every command has `--json`; also works without daemon for basic ops |
| `hxd` daemon | same as CLI; tree-sitter + language servers | Storage, index, coordination, file watching, event stream |
| MCP server | `hx mcp` (stdio) | Native tool surface for Claude Code and other agents |
| Studio | **Tauri** desktop app: TypeScript + React front end, graph via Sigma.js (WebGL) or Cytoscape.js, Monaco for code | Visualization |

## 3. Agent side

### 3.1 Lightweight, token-cheap output
- Default output is compact; `--json` gives stable schemas; `--brief` gives one line per item.
- `hx status` reports **symbols** changed, not just files: `M src/net.c::socket_open (+12 −3)`.
- Diffs can be scoped: `hx diff --symbol parse_header`, `hx diff --signatures-only`.

### 3.2 Coordination (multiple agents, same repo)
- **Leases**: `hx claim src/net.c::socket_open --ttl 10m` — soft lock at symbol granularity. Others see it in `hx who` and get a warning (or block, by policy) when they touch it.
- **Lanes**: lightweight per-agent workspaces (git worktrees managed by hxd) that auto-rebase onto the shared base continuously, so conflicts surface early instead of at merge time.
- **Event bus**: agents can `hx watch --symbol X` to be told when someone changes something they depend on (call-graph aware: changing a callee notifies callers' owners).

### 3.3 Context-saving marks
- `hx mark "parser refactor: lexer done, next is AST nodes" --files ... --next "..."` stores a checkpoint: summary, touched symbols, open questions, next step.
- `hx resume` prints the latest marks for this lane in a compact block — a ready-made context for a fresh agent session.
- Marks attach to commits but aren't commits; they're cheap and can be squashed away.

### 3.4 Better commands (vs git)
| Need | git | hx |
|---|---|---|
| Who changed this function and why | `git log -L` + reading | `hx why src/net.c::socket_open` (commits + intents) |
| Line → commit | `git blame` | `hx origin file:line` → commit, intent, mark |
| Undo my last logical step | reset/revert juggling | `hx undo` (operation log, like jj) |
| Save work-in-progress safely | stash | automatic: working copy is always snapshotted |
| Apply a change to another branch | cherry-pick, conflicts | `hx port <change> --to <branch>` with symbol-anchored patch |

### 3.5 Same-file editing and merging
- **Symbol-anchored edits**: two agents editing *different functions in the same file* never conflict — hx merges at AST-node level, not line level.
- **Semantic merge**: when both touch the same symbol, hx tries a structured 3-way merge on the syntax tree; if it fails, the conflict is reported as a *symbol-level* conflict with both versions and their intents, which is far easier for an agent to resolve.
- Rename/move detection at symbol level (moving a function to another file is not a delete + add).

### 3.6 Better patches
- **hx patch format**: anchors hunks to `file::symbol` + a content hash instead of line numbers, so a patch still applies after unrelated edits above it.
- Carries intent, required symbols (dependencies), and the build profiles it was verified on.
- Exports to standard unified diff for interop.

## 4. Human side — hacx Studio

Visual language: black background (`#0a0a0c`), high-contrast accents, one hue per relation type, monospace for code, thin luminous edges.

### 4.1 Views
1. **Project map** — components → files as a zoomable graph. Edges = include/import/call relations, colored by type. Headers are first-class nodes.
2. **File view** — code (Monaco, read-only by default) + side menu of symbols.
3. **Symbol graph** — click a function, follow call edges in/out across files.
4. **History** — timeline; each commit colors the files and APIs it touched; heatmap mode shows churn over a range.
5. **Builds & tags** — per tag/build profile: active macros, which code is enabled/disabled, patches applied.

### 4.2 Symbol side menu (color-coded classes)
| Class | How detected | Accent |
|---|---|---|
| Application-callable API | exported / in public header / annotated | cyan |
| Non-API (module-public) | visible across files but not exported | amber |
| Internal helper | `static`, private, unexported | violet |
| Macro / build control | `#define`, feature flags | green |
| Callback / handler | passed as function pointer / registered | pink |

Overrides via `.hacx/classify.toml` or doc annotations (`@api`, `@internal`).

### 4.3 Function header banners
Selecting an API shows a banner: signature, doc comment summary, params/returns, owning component, callers count, last changed (commit + intent), current lease holder if any.

### 4.4 Live editing
hxd streams file-change events; Studio shows edits as they happen, tinted by which agent/human made them (leases give identity).

### 4.5 Line → commit
Select any line → jump to the commit that last changed it, with intent and mark; step further back through that line's history. Same feature is `hx origin` for agents.

### 4.6 Tags, patches, build macros
- Tags are richer: a tag can carry a **build profile** (compiler, `-D` macros, target) and a patch stack.
- Studio shows, per build, which `#if` branches are live (dimming dead code) and which patches differ between two tags.
- Source of truth for macros: `compile_commands.json` / CMake presets / a `.hacx/builds.toml`.

### 4.7 Online: hub, presence and the organization view
hacx goes online through a **self-hosted hub** (`hxhub`), not a SaaS. Each machine keeps its own working tree; history meets through push/fetch/merge, and *presence* is live.

- **Hub** (`hxhub serve --data <dir> --listen <addr> [--tls-cert --tls-key]`): users with bearer tokens (`hxhub user add <name>` prints the token once; only its BLAKE3 hash is stored), repositories named `org/repo` (created on first push, every hub user can read and push them — the hub *is* the organization). Stores are ordinary hacx object stores.
- **History sync**: `hx remote add origin https://hub:7420/acme/app --token …` (token kept in `.hacx/remotes.json`, never versioned or exported), `hx push`, `hx fetch` (branches land as `origin/<branch>`), `hx pull` (fetch + the structured merge), `hx clone <url> [dir]`. Transfer is a zstd pack of raw objects; every object is re-hashed on arrival. Branch updates are compare-and-swap and fast-forward only unless `--force`.
- **Presence**: an `hxd` whose repo has a remote opens a *session* on the hub (user from the token, machine name, branch, head, agents present, leases) and posts each live edit as it happens: path, symbols touched, who made it (agent id or the human) and the file's current text (≤ 256 KiB). It long-polls the hub for everyone else's sessions and edits, and relays them to Studio as `org` events. HTTP long-polling keeps it proxy-friendly and needs no WebSocket client.
- **Studio**:
  - An **Org** view lists every repo on the hub → each branch ("tree") → the machines on it, with their users, agents and the files they have open edits in.
  - Wherever a file is being edited, by anyone in the organization, its file row and editor box show a badge and a blinking glow outline while edits keep arriving (static once idle):
    - an AI mark plus `[user]:agent-id` for an agent;
    - just `[user]` for a person.
  - *View live copy* opens their current text against yours, read-only.
- **Real time is presence + live view, not co-editing**: nobody types into anybody else's buffer, and edits meet through commits and merges as before.

## 5. Language support

Target: **every major language** (decided). Two tiers so this stays achievable:

- **Tier A — structural (all languages, day one):** tree-sitter grammars give symbols, visibility, headers/imports and AST-level merge for C, C++, C#, Java, Kotlin, Go, Rust, Python, JS/TS, Ruby, PHP, Swift, Lua, Bash, etc. Adding a language = grammar + a small query file (`languages/<lang>/symbols.scm`).
- **Tier B — semantic (precise cross-file call graph, type resolution):** via LSP when available (clangd, rust-analyzer, gopls, pyright, tsserver, jdtls…). hxd runs them headless; without one, call edges fall back to name-based heuristics and are drawn dashed in Studio.
- Build macros: C/C++ via `compile_commands.json` / CMake presets; other ecosystems' feature flags (Cargo features, Go build tags, `#if` in C#) map onto the same build-profile model.

## 6. Roadmap

| Phase | Deliverable |
|---|---|
| 0 ✅ | Repo scaffold, Rust workspace, this doc agreed; CI added in phase 7 |
| 1 ✅ | Object store + change model, `hx` status/diff/commit/log with `--json`, symbol-level `status`/`diff` (tree-sitter), git import/export bridge |
| 2 ✅ | `hxd` daemon: index, fs watch, WebSocket events; `hx origin`, `hx why` |
| 3 ✅ | Studio MVP: project map, file view, symbol side menu with classes, header banners, line→commit |
| 4 ✅ | Agent coordination: leases, lanes, marks/resume, MCP server |
| 5 ✅ | Semantic (AST) merge + hx patch format |
| 6 ✅ | History heatmap, build profiles & macro visualization, tag patch stacks |
| 7 ✅ | Close the known gaps: renames everywhere, LSP call hierarchy, writable Studio, attributed live edits and `hx watch`, marks in changes, exec bit on Windows, wider build-condition coverage, git tag import, CI |
| 8 ✅ | Online: `hxhub`, push/fetch/pull/clone, live presence across machines, Studio organization view and live editor badges |
| 8.1 ✅ | Automatic git following (no import step), 2× faster import, tracked-but-ignored files |
| 8.2 ✅ | Token-cheap code reading for agents (`hx grep`, `hx code`, outline filters), GDScript, `hx diff <path>`, rtk filter |
| 8.3 ✅ | Agents do whole steps in one call: `hx explore`, `hx precedent`, batch `hx edit`; catalog reference churn hidden |
| 8.4 ✅ | Project memory: facts anchored to symbols (`hx remember`), task trails, recalled by `hx explore` and checked against the code |
| 8.5 ✅ | Context levers: `hx brief` (a stable, cacheable project brief), the agent workflow as MCP tools with the brief in the server instructions, `hx edit` echoes its diff and takes part-of-line old text, per-session dedupe in `hx code`, ranked TESTS in `hx explore` |

## 7. Decisions
| # | Question | Status |
|---|---|---|
| 1 | Git layer vs. new VCS | **New VCS** + mandatory git bridge |
| 2 | Core language | **Rust** — compile-time memory/thread safety for a multi-agent daemon; native fit with Tauri and tree-sitter |
| 3 | Source languages | **All major** — tree-sitter tier A, LSP tier B |
| 4 | Studio shell | **Tauri desktop app** |
| 5 | Online | **Self-hosted hub**; real time = **presence + live read-only view** (no shared-buffer co-editing) |

## 8. Implemented (phases 0–8.5)

| Crate | Contents |
|---|---|
| `hx-core` | Stat cache (`.hacx/index`: size + mtime → id, racy-mtime safe); BLAKE3 object store (zstd on disk, ids over uncompressed bytes); trees (sorted JSON, deterministic); changes with stable k–z `change_id` that survives `--amend`; refs/branches/HEAD; rev syntax (`@`, `@~N`, branch, hex prefix, change-id prefix); working-copy scan honoring `.gitignore` + `.hacxignore`; `eol` policy (keep / lf) |
| `hx-symbols` | tree-sitter tag queries for 17 languages; visibility (public / module / private), signatures, doc comments, call sites (plain / method / scoped) and imports per file (C, C++, C#, Go, Java, JS, TS, TSX, Kotlin, Lua, PHP, Python, Ruby, Rust, Scala, Shell, Swift); qualified names (`Parser::parse`, `net::Socket`); symbol diff that ignores moves and doesn't flag a class when only its methods changed |
| `hx-git` | `git import` / `git export` through the `git` binary; incremental and SHA-preserving via `.hacx/git/map`; change id + intent in `Hacx-Change-Id` / `Hacx-Intent` trailers; adopts `eol=lf` when git uses autocrlf; adds `/.hacx/` to `.git/info/exclude`; refreshes git's index after exporting to the checked-out branch |
| `hx-cli` | `init status diff commit log show origin why symbols branch switch config git daemon store cat claim release who mark marks resume lane merge patch pick mcp heat builds cond tag`, all with `--json`; `--as <agent>` sets identity |
| `hx-engine` | Logic shared by CLI and daemon: status/diff reports, commit, line origin (blame, first-parent, maps working-copy lines too), symbol history (`why`), project graph (imports resolved per language — Rust crates/modules, C headers → sibling sources, Python/JS/TS paths; call edges marked *resolved* or *name match*; parses cached by content id) |
| `hxd` | Local daemon: HTTP JSON API + WebSocket `/api/events` on 127.0.0.1; token in `.hacx/daemon.json` + loopback Host check; file watcher (150 ms debounce) pushing `files_changed` (with symbol status vs HEAD) and `head_changed`; `/api/graph`, `/api/file`, `/api/symbols`, `/api/origin`, `/api/why`, `/api/log`; CORS only for the Studio origins |
| `hx-engine` (phase 4) | `coord`: agent identity (`HX_AGENT` → lane agent → author); leases on `path` / `path::Symbol` (a file or type lease covers what is inside it), TTL-expiring, exclusive-create files, renew/force/release, commit and status check overlaps (`config leases warn|block`); marks with summary, next step, questions and the files/symbols in flight; `resume` context block. `checkout`: working-copy update that refuses to clobber local edits; `switch`. `lane`: create (branch `lane/<name>` + workspace), sync (fast-forward, or replay lane changes onto the new base keeping change ids when files are disjoint; otherwise a symbol-level overlap report and no rewrite), land (sync + fast-forward, updating the main working copy), remove (protects unlanded work) |
| `hx-core` (phase 4) | Shared store vs per-workspace state: a lane's `.hacx/` holds only `lane.json`, `HEAD`, `index`; objects, refs, config, marks, leases resolve to the main store |
| `hx mcp` | MCP server over stdio (protocol 2025-06-18): 30 tools (`hx_explore`, `hx_code`, `hx_edit`, `hx_grep`, `hx_precedent`, `hx_remember`, `hx_memory`, `hx_calls`, `hx_watch`, `hx_status`, `hx_diff`, `hx_log`, `hx_show`, `hx_origin`, `hx_why`, `hx_symbols`, `hx_commit`, `hx_claim`, `hx_release`, `hx_who`, `hx_mark`, `hx_resume`, `hx_lane`, `hx_merge`, `hx_patch`, `hx_pick`, `hx_heat`, `hx_cond`, `hx_tag`, `hx_switch`), each running `hx` itself so output is the compact CLI text (or `json: true`); optional `workspace` runs it in a lane; identity is `HX_AGENT` or `<client>#<pid>`. Register: `claude mcp add hacx -- hx mcp` |
| `hxd` (phase 4) | `/api/coord` and `coord_changed` events (leases, lanes, marks); Studio shows lease locks per file, the holder in the header banner, and agents/leases/lanes in the top bar, all live |
| `hx-engine::merge` (phase 5) | Structured three-way merge. Files are cut into units (each definition as whole lines, with its leading comments/attributes/decorators) keyed by `(kind, qualified name, occurrence)`, separated by gaps and framed by head/tail. `diff_text(old,new)` → unit edits (modify / add after X / delete); `apply_text(cur, edits)` replays them by key; a merge is `apply(ours, diff(base, theirs))`. Both-sides-changed units recurse into children (methods of a class / `impl`), then line diff3 inside the unit. Two agents appending functions, or editing neighbouring functions, never conflict. Conflicts are named by symbol (`both_modified`, `deleted_modified`, `modified_deleted`, `both_added`) with diff3 markers that include the base. Safety net: a clean result that stops parsing while both inputs parsed is retried with diff3 or flagged `syntax`. Unsupported languages, binary files and two-definitions-on-one-line fall back to line diff3 |
| `hx-engine::integrate` (phase 5) | merge-base, tree merge, `hx merge` (fast-forward, clean merge auto-committed with two parents, or conflicts with `.hacx/MERGE` state; `hx commit` finishes once markers are gone; `--abort` restores). Lane sync now replays lane changes with the structured merge and merges uncommitted lane edits into incoming changes; only real overlaps stop it. `land` merges main's local edits the same way. Merge changes export to git as real merge commits |
| `hx-engine::patch` (phase 5) | `hxpatch/1` (JSON): message, intent, author, change id, base; per file the added content, the deleted blob, or **symbol-anchored edits** (line hunks with context for unsupported files). Applying checks the old text per symbol, places additions by neighbour keys, merges into symbols that changed meanwhile, reports `applied` / `merged` / `already_applied` / `conflict`. `hx patch create/apply`, `hx pick <rev>` (apply + commit with `Picked-From:`) |
| `hx-engine::builds` (phase 6) | Build profiles from a versioned `hacx.builds.toml` (`[profile.<name>]`: `defines`, `undefines`, `strict`, Rust `features` and `cfg`, optional `compile_commands` whose per-file `-D`/`-U` flags are merged in). Conditional regions: a C preprocessor evaluator for `#if/#ifdef/#ifndef/#elif/#elifdef/#else/#endif` (C, C++, C#, Objective-C, CUDA) with full integer expressions, `defined`, macro values evaluated recursively, local `#define`/`#undef`, line continuations and include-guard detection; and Rust `#[cfg(...)]` (`all`/`any`/`not`, `feature = "x"`, `target_os = ...`) applied to the following item (brace/semicolon matching that skips strings, raw strings, chars and comments) or the whole file for `#![cfg]`. Three-valued: active, compiled out, or unknown when the profile doesn't say (non-strict profiles never dim on a guess). `hx builds`, `hx cond [file] -p <profile> [--macros]` |
| `hx-engine::heat` (phase 6) | Churn per file and per symbol over a window (`-n` changes, `--since 30d`, `--path` prefix): change count, lines added/removed, authors, first/last touch and a recency-weighted score (half-life 14 days), normalised to 0–1. Each change's touches are cached in `.hacx/cache/touch/<id>.json` (changes are immutable); merges are skipped. `hx heat` |
| `hx-engine::tags` (phase 6) | Tags in `.hacx/tags/<name>.json` (names may contain `/`), resolvable as revisions (`v1.0`, `tags/v1.0`). A tag records its target, message, build profile and the **patch stack** since a base tag (default: nearest tagged ancestor): each entry's change id, summary, intent, `Picked-From:` origin and `Verified-On:` profiles. `hx tag new/list/show/diff/export/rm`; `diff` compares two tags (or any revs) from their merge base and matches patches across picks; `export` writes the stack as numbered hxpatch files. `hx git export` also writes them as git tags (annotated when there is a message) |
| `hx-engine::patch` (phase 6) | `verified_on` from the change's `Verified-On:` trailer (`hx commit --verified-on debug,release`) or `hx patch create --verified-on`; `requires`: symbols outside the patch, called from the symbols it adds or modifies, that resolve to exactly one definition in the tree. `apply` reports those missing from the working copy (`MISSING helper in util.rs`) |
| `hxd` / Studio (phase 6) | `/api/heat`, `/api/builds`, `/api/regions`, `/api/tags`, `/api/tagdiff`; `tags_changed` events. Studio top bar: build-profile picker (remembered per repo) and a 🔥 heat toggle. Profiles dim compiled-out code in the editor and mark each `#if`/`#[cfg]` with its verdict (hover: condition and the names it reads); the code title shows lines out and unknowns. Heat colors map nodes and puts a churn bar beside each file. History gains **Heat** (window 7/30/90 days/all, hottest symbols per file) and **Tags** (patch stacks with picked-from and verified-on marks, and a compare-with view: only-in-A, only-in-B, in both) |
| `studio` | hacx Studio (React + Vite): **Map** — one folder level at a time (`studio/src/mapModel.ts`): subfolders (single-folder chains merged), name groups (`test_*`) when a big flat folder's files share prefixes, and files; links folded onto them, the 220 strongest drawn; a computed layered layout (users above what they use: longest path over strongly connected components, barycenter-ordered rows, wrapped), so a level appears in milliseconds and the same scope always looks the same; breadcrumbs, click for links and an info card, double-click to open a folder or group in place (several depths on one map, links folded between them; the rest of the links appear on focus), the info card lists where a node links beyond the view and one click widens the scope to hold both ends and opens them; clicking a link (or a partner in the info card) opens a relation view: only the files that connect the two ends, in facing columns (folded into subfolders and name groups past 40), with every link listed by file pair, symbol and line; **lineage** steps through commits on the map (list loads without diffs, each commit's report fetched as you step, `GET /api/log?skip=`): what the commit changed blinks yellow, the files that call a symbol it modified, removed or renamed (or import a file that lost one) ring red, the links that carry it blink red and the rest fade; "open on map" expands down to them; each commit names its agents (`Co-Authored-By:` trailers and the agents of its marks, which `/api/log` now returns) in the list, the bar and under the changed nodes, and a filter steps through one agent's commits; zoom: wheel, double-click empty space (Shift: out), clicking a node too small to read brings it close, + − ⤢ buttons and the + - 0 keys; nodes are rounded cards drawn as SVG (`mapArt.ts`: folder/layers/file glyph, accent, agent badges); agents show as their brand logos (`agentLogos.ts`, transparent PNGs from @lobehub/icons-static-png in `studio/public/agents`, see SOURCE.md); **3D system** (`System3D.tsx`, `systemModel.ts`, three.js, lazy-loaded chunk) — opened from a folder or a relation, the folder is a semi-transparent sun holding its used APIs as moons, the folders it talks to orbit as planets with their own moons inside, arcs join user to used with pulses travelling along them; bodies are shader glass (fresnel rim, latitude lines, a slow sweep) with additive glows and tilted rings; hover lights a body’s links, click flies to it and lists them, double-click a moon opens its code and a planet becomes the sun; relation arcs are pickable too (hover names them, click shows user and used with the other relations between the same two bodies, double-click opens the used code); **◍ 3D** on the map opens the whole repository (top folders orbit, root files form the sun, links between any two); rotation can be stopped and stays stopped; lineage works in 3D too (⟲ lineage in its header, the same commit bar): bodies and moons the commit changed blink in the changed color with the agents' logos on their labels, bodies and moons that use what changed turn the reach color, the arcs that carry the change blink and carry the pulses, everything else dims; the 2D map is hidden under the 3D view so its see-through background reaches the window; live agent work shows in 3D as it happens: bodies and moons of files being edited glow and pulse in the live color for 8 s, the agents editing a body ride on its label (logo and name), and a live feed lists recent attributed edits (agent, file, symbols, age); **Settings** (⛭ in the top bar, Ctrl+,; `studio/src/settings.ts`, `SettingsPanel.tsx`) — one schema of ~130 settings drives the panel (search, per-setting and per-section reset, JSON export/import), the theme (CSS variables), the 2D map (cytoscape style restyled live) and the 3D view (shader uniforms, geometry, motion, limits; the scene is rebuilt keeping the camera); a Transparency section covers every layer down to the window itself, which is created transparent (`tauri.conf.json`) so window opacity below 1 shows the desktop; import (blue) and call (pink, dashed when name-matched) arrows; **Code** — Monaco with symbol-class gutter bars, header banner (signature, doc, calls/callers, last change), click a line number for its origin change; **History** — changes with the files and symbols each touched; live edits flash in the file list, map and editor |
| `studio/src-tauri` | Desktop shell (Tauri 2): `open_repo` adopts a git repo on first open (hxd imports it, see phase 8.1), reuses a running `hxd` (daemon.json + ping) or starts one (`HACX_HXD`, next to the app, or `PATH`) and stops it on exit; recent repositories; strict CSP. Not a default workspace member: `cargo build -p hacx-studio`, or `npx tauri dev` in `studio/` |

Verified on a real 18-commit repo: import in ~1.3 s, clean `hx status` and `git status` after import, export of a new hx change lands on top of the original git SHA.

**Phase 7** (closing the phase 0–6 gaps):

| Area | Contents |
|---|---|
| Renames | Symbol diff reports `renamed` (same body, new name; similarity ≥ 70 %) with `from`. Merge: `UnitEdit::Rename`/`Move`; a rename on one side and an edit on the other merge cleanly (names masked before diff3), a reorder by one side is kept (moves applied first, anchored on base keys), rename vs delete conflicts. Tree merge follows file renames (one side's renames are mapped back, merged per path, then moved). hxpatch: `Status::Renamed` with `from`. Heat and `why` follow file and symbol renames (touch cache v2 in `.hacx/cache/touch2/`, `why` now served from it and fast). `origin` walks every parent (newest first) and follows renames |
| LSP (tier B) | `hx-engine::lsp`: a minimal JSON-RPC client (Content-Length framing) that starts the language server for the file's language (`HX_LSP_<LANG>` overrides; PATH and `~/.cargo/bin` searched), waits for it to be ready and asks `prepareCallHierarchy` + incoming/outgoing calls. `hx calls <path::symbol>`, MCP `hx_calls`, `/api/calls`, Studio "Exact calls" in the banner. Without a server it falls back to the name-matched graph and says so |
| C vs C++ headers | `language_for(path, src)` sniffs `.h` files (classes, templates, namespaces, `::`, comments stripped first) |
| Exec bit | `hx chmod +x/-x <paths>` records overrides in the workspace (`exec.json`) used by status/commit and cleared on commit; Windows no longer only inherits it |
| Marks in changes | `Change.marks` holds the marks written on the parent by the committing agent; exported/imported through the `Hacx-Marks:` trailer; `origin`/`resume` read them |
| Builds | Go build constraints (`//go:build`, `// +build`, `_os`/`_arch` file suffixes; profile `tags`), Rust `cfg_attr` (soft regions, a nested `cfg` hardens them) and `#[cfg]` on statements, macros from quoted `#include`s (followed relative to the file, cycle-safe), CMake presets as `cmake:<name>` profiles |
| Leases | Claim/release take `.hacx/leases/.lock`, closing the overlapping-claims race. Presence files (`.hacx/presence/`) are refreshed by every CLI call made with `HX_AGENT` |
| Live edits / watch | hxd numbers every event (in-memory log of 2000), computes a per-edit line delta and attributes it (lease holder, else the one present agent), and emits `lease_violation` when someone else edits a leased file or symbol. `/api/changes?since=&wait=&path=&symbol=` long-polls; `hx watch [--path] [--symbol] [--once]` and MCP `hx_watch` wrap it (`--symbol` matches the symbol and its members; pair with `hx calls` to watch callers too) |
| `requires` | Callees resolved through the file's resolved imports first, then by unique name; `hx patch apply --strict` (and MCP `strict`) refuses a patch whose requirements are missing |
| Writable Studio | hxd POST endpoints (`/api/write` with an expected hash → 409 when stale, `/api/commit`, `/api/claim`, `/api/release`, `/api/tag`, `/api/merge/abort`; paths confined to the repo). Studio: Edit/Save (Ctrl+S)/Revert in the editor with stale detection, commit box (message + intent), merge state with unresolved files and Abort, conflict-marker highlighting, Claim/Renew/Release in the banner, new tag form, present agents in the top bar, toasts for lease violations, line-age gutter with heat on |
| Tags | `hx git import` brings over git tags on imported commits (annotated messages kept; existing hacx tags win), oldest first so stacks chain. A tag's stack refreshes itself when its base tag moves, or falls back to the nearest remaining tag when the base is deleted |
| CI | `.github/workflows/ci.yml`: `cargo test` + `clippy -D warnings` on Linux and Windows, Studio `npm ci`, `tsc -b`, `vite build` |

**Phase 8** (online):

| Area | Contents |
|---|---|
| `hx-core::sync` | Packs: zstd stream of `id | len | encoded object`, every object re-hashed on arrival (`Repo::put_raw`). `pack_ids` sends the changes the other side lacks plus their trees/blobs minus what the boundary snapshots already hold; `check_connected` verifies a tip is complete down to a known set |
| `hxhub` (`crates/hx-hub`) | Self-hosted hub (axum; HTTPS with `--tls-cert/--tls-key` via rustls, or behind a TLS proxy; warns on plain HTTP off loopback). Users and tokens (`hxhub user add/list/rm`; BLAKE3 hashes only, re-read per request). Repos `org/name` under `repos/`, created on first push. `/api/refs`, `/api/changes`, `/api/objects` (pack upload), `/api/pack` (download), `/api/ref` (compare-and-swap, fast-forward only unless forced, connectivity checked). Live: `/api/live/state` (session presence + edits with text ≤ 256 KiB), `/api/live` (organization snapshot + events, long-poll ≤ 55 s), `/api/live/file`, `/api/live/leave`; sessions expire after 45 s of silence; events `joined`/`edit`/`session`/`left`/`ref` |
| `hx-remote` | Remotes in `.hacx/remotes.json` (`HX_HUB_TOKEN` overrides), blocking HTTP(S) client (ureq + rustls), `push`/`fetch`. CLI: `hx remote add/list/rm`, `hx push [--force]`, `hx fetch` (→ `origin/<branch>`), `hx pull` (fetch + structured merge), `hx clone <url> [dir]` |
| `hxd` hub link | With a remote, a publisher thread posts the session (machine, branch, head, agents present, leases, dirty files with symbols) on every live edit (batched 300 ms) and every 10 s; edits carry the agent the watcher attributed (none = the person) and the file text. A poller long-polls the hub and emits `org` events; `/api/org`, `/api/org/file`. The session leaves on shutdown |
| Studio | **Org** tab: repos → branches → session cards (user, machine, you, head, agents with the AI mark, leases, files with status, symbols and editor badges) and an activity feed (edits collapsed per editor and file, joins, leaves, pushes). Top bar `☁ user · N online`. Files being edited anywhere in the organization get a blinking glow outline and badges in the file list; the editor box gets the glowing frame and a strip with `✦ [user]:agent-id` (agents) or `[user]` (people) and the symbols being edited; clicking a badge opens their live copy as a read-only diff that follows their edits. Own agents' edits show too; own typing does not. Without a hub, local agent edits still get badges |

Verified on one machine with a hub and three workspaces (alice; bob with agent `claude-7`; bob as a person): push/clone/pull with a symbol merge, a refused non-fast-forward push, live badges and outlines, live copy, org view and feed.

**Phase 8.1** (following git automatically):

| Area | Contents |
|---|---|
| `hx-engine::gitsync` | A hacx repository sharing its folder with git mirrors it with no command. First use (`hx <anything>`, `hx init`, hxd, Studio's open) creates `.hacx/` at the git root and imports the history; afterwards each `hx` command and every change under `.git/` (HEAD, refs, packed-refs) while hxd runs picks up what git did. git's current branch `b` becomes hacx branch `b` and HEAD follows git's checkouts; `git/<b>` records where git is. The hacx branch only fast-forwards: hacx changes not yet exported are kept, and if both moved the result says `diverged` (`hx merge git/<b>`). Git tags on newly imported commits become hacx tags. Cheap when nothing changed: `.hacx/git/synced` holds the last git sha and branch, and git's refs are read straight from `.git/` (no process). `.hacx/git/sync.lock` keeps hx and hxd from importing at once. Off: `hx config git_sync off` or `HX_NO_GIT_SYNC=1`; lanes never sync. A git repository nested inside a hacx one is its own project |
| `hx-git` import | One `git cat-file --batch` process; git trees converted once per git tree sha (unchanged subtrees reused across commits), blobs once per blob sha; `rev-list` stops at commits already imported (`--not` the git shas of known hacx tips); sha-256 git repos supported; map saved every 250 commits; progress callback. 823-commit, 800-file project: 116 s → 61 s debug, 41 s release |
| Working copy | Files tracked in HEAD stay tracked even when an ignore rule matches them (git semantics): they were showing as deleted after importing repos with force-added files |
| hxd / Studio | `git_import {done,total}` events and `importing` in `/api/info` drive a progress bar in Studio (the commit box and change count wait until it's done); `git_synced` events show what was picked up from git as a toast (`imported 1 git commit(s); beta moved to …`, a lasting warning when diverged). The Tauri `open_repo` only creates `.hacx/` and lets hxd import in the background |
| CLI | Progress on stderr (`hx: importing git history n/total`), one line when something was picked up (`hx: imported 2 git commit(s); main moved to …`); `hx config git_sync on|off`; `hx log | head` no longer panics on the closed pipe |

Verified on a large real repository (800+ commits): a fresh `git clone` with only `hxd` started shows the import progress in Studio, then branch `beta` at the same tip as a manual import with a clean working copy; a `git commit` made in the clone appears in Studio within a few seconds.

**Phase 8.2** (agents read less):

| Area | Contents |
|---|---|
| `hx-engine::nav` | `hx grep <regex> [path…]` (`-w`, `-i`, `-F`): hits grouped by the innermost definition they fall in (`function _hand_event 5381-5412`), lines trimmed to 160 chars, capped (80 total, 25 per file) with a count of what was left out. `hx code FILE::NAME` / `FILE:LINE` / `NAME`: one definition's numbered source (400 lines max, then a count), ambiguous names list every match, a miss suggests similar names. `hx symbols FILE -g TEXT -k KIND` filters the outline |
| GDScript | `hx-symbols::gdscript`: no tree-sitter grammar; a line scan over the source with strings and comments masked finds `func` (function / method in an inner class), `class`, `signal`, `enum`, file- and class-level `const`/`var`; extents by indentation (a definition ends at the next statement indented no deeper; bracketed and `\` continuation lines don't count); `#`/`##` doc comments above; `_name` is private; calls (plain, `obj.m()` method, `Type.f()` scoped); imports from `preload`/`load`/`extends "…"`, resolved from `res://` (the folder holding `project.godot`) on the map. A 21 k-line file takes ~0.6 s |
| CLI | `hx diff` takes paths after its revisions (git style, `--` to force); `hx --help` ends with a short guide for agents |
| rtk | `integrations/rtk/filters.toml`: an rtk filter for `rtk hx …` (blank lines, colors, import progress, 600-line cap) so rtk tracks hx. rtk's Claude Code hook (0.38) rewrites only commands built into rtk, so `hx` is not prefixed automatically; hx output is compact on its own (rtk measured 0 % to strip from `hx code`) |

**Phase 8.3** (one call per step of an agent's work):

| Area | Contents |
|---|---|
| `hx explore <words…>` | `hx-engine::explore`: one answer for "where is the code for this task". Scans code, test and doc files; scores each definition on its own lines (children excluded) by IDF of each word, ×4 when the word is in its name, a bonus for distinct words, a size penalty, lower weight for hidden/`qa`/`tools` folders and `_debug` helpers; the best definition for each word (rarest first) is lifted into the top. Prints a MAP (≤ 25 files, best definitions per file with line ranges), CODE (whole definitions up to 60 lines, else the signature and the 14 lines with the rarest words, plus `called from`), TESTS that name the shown files or definitions, DOCS (best line each), within `--budget` tokens (8000). `--in PATH` limits the scan |
| `hx precedent FILE::NAME` | `hx-engine::precedent`: walks back (≤ 600 changes, skipping ones where the file is unchanged) to the newest change that added or modified that definition together with other files, then prints that definition's patch and the other parts of the change that share its new identifiers, call it or are called by it, best first, each ≤ 60 lines; docs/config keep only the hunks that mention the new names and come after code; catalogs are counted; the rest is listed by name |
| `hx edit` | `hx-engine::edit`: a script on stdin (or `-f`) of `@@ create|append FILE`, `@@ replace|insert-after|insert-before|delete FILE::NAME`, `@@ change FILE[::NAME]` with `<<< old === new >>>` blocks (old must occur once in the definition; if only indentation differs it still matches and the new lines take the file's indentation). Operations apply in order with symbols re-read between them; files keep CRLF/LF; everything is checked first and nothing is written if any operation fails (every failure is listed, a missed name suggests similar ones). Reports per file `+/-` and the symbols changed |
| Catalogs | `.po`/`.pot` `#:` reference lines are left out of `hx status`/`diff`/`show` counts and patches (`FileReport.refs` counts them): a catalog regeneration reads `+308 -2 (845 #: reference lines moved, not shown)` |
| CLI | `hx grep` accepts `-n -r -R -E -H` as no-ops (always on); the `hx --help` guide leads with explore / precedent / one `hx edit` call / several `hx code` targets at once. The touch cache moved to `touch3` (GDScript symbols are new in it) |

**Phase 8.3b** (agents use it): a benchmark (3 cold runs per side, same task on a large real project) showed the 8.3 commands were barely used: agents ran `hx --help`, then explored with `sed`/`cat`/`head` as before, and cost was even with git. The tool output itself was small (~30–36 k tokens a run); the cost is the number of requests, each re-reading a ~150 k context. So:

| Area | Contents |
|---|---|
| `hx --help` | Opens with a four-step workflow for agents (explore → one `hx code` → one `hx edit` → the project's own steps and commit) and why: every call re-reads the context |
| `hx explore` | Adds RULES (bulleted, firm lines from `CLAUDE.md`/`AGENTS.md`/`CONTRIBUTING.md` about the task's words or tests, translation, formatting, commits; whole bullets, deduplicated) and PRECEDENT: among the best definitions, the past change that touched the most of them, counting modifications ×3 (extending code is the closer analogy than creating it), shown as `hx precedent` would show it. Sections come most useful first (rules, precedent, code, tests, docs, map) with a note not to cut the output with `head`; budget 9000 tokens |
| `hx precedent` | Debug hooks are left out; tests that share the new names rank higher |

**Phase 8.3c** (fewer calls): traces of the 8.3b runs showed two leftovers. `hx explore` output (~50 KB) was over what Claude Code's tool shows inline, so it was saved to a file and read back in an extra call; and two of three agents made their edits with the built-in editor, one call (plus a Read) per edit. Now `hx explore` stays under ~28 KB (budget 7000 tokens; the precedent is chosen first and the code fills what is left), `hx --help` says why one `hx edit` beats the editor tool, `@@ change FILE::(top level)` (or `FILE::`) means the whole file, and `@@ create` gives a new file the line endings of the files beside it.

**Phase 8.3d** (answer the follow-ups): after `hx explore`, every run made the same lookups: every place the task's rare word occurs, the storage module the precedent created (to copy its shape), and the test that changed with it. `hx explore` now adds WHERE "<rarest word>" IS USED (code lines, comments and debug helpers left out, grouped by definition, 40 lines max, outside tooling/docs folders), and the precedent gets half the budget and shows an outline (top-level signatures) of up to two source files the change created that are part of the recipe, as templates.

**Phase 8.4** (project memory, `hx-engine::memory`): every request of an agent starts with ~64 k tokens of its own setup, so after 8.3 the remaining lever is what each new agent has to rediscover. Memory keeps it, in `.hacx/memory/` (local, not versioned):

| Area | Contents |
|---|---|
| Facts | `hx remember "text" --about FILE::NAME --about FILE`: what the code doesn't say (where things live, conventions, pitfalls). Each symbol anchor stores a fingerprint of the symbol's source (FNV-1a over its lines, line-end whitespace ignored); on recall a fact is ✓ when its code is unchanged, "! X changed since; check" when it changed, and an anchor whose symbol is gone is dropped (a fact with no anchor left is no longer shown). `hx memory` lists them, `--forget ID` removes one |
| Trails | Recorded without asking: `hx explore` opens a session (its words), `hx code` adds what was read, `hx commit` closes it into a trail with the symbols the change touched. A later exploration sharing at least two words is told which change did similar work, what it changed and what it read |
| Recall | `hx explore` opens with MEMORY: facts anchored to its best definitions (+3 per symbol, +1 per file) or sharing its words, ✓/! marked, and up to three matching trails |
| Guide | `hx --help` step 5: in the same call as the commit, `hx remember` what the next agent should know |

Measured (warm runs, 3 each, cost in input-token equivalents): agents doing a follow-up task in the same area cost 426 k with hacx and memory vs 613 k with git (−31 %); only the run that called `hx explore` saw MEMORY (364 k), the two that went straight to `hx show` did not.

**Phase 8.5** (context levers):

| Lever | What |
|---|---|
| `hx brief` | A short brief that is identical for every agent on one repository state: top-level files, a LAYOUT of the folders with the most code (file types, biggest code files; hidden, vendored, `qa`/bench/example and date-named one-off folders left out), the project's RULES for agents and how many memory facts exist. No timestamps, sorted output, so it can live in the cached part of a prompt, where it costs a tenth of a tool result. `hx brief --write [FILE]` puts it (without RULES, plus the workflow) between markers in CLAUDE.md or the file given, replacing an earlier one |
| MCP agent tools | `hx mcp` gains `hx_explore`, `hx_code`, `hx_edit` (script on stdin), `hx_grep`, `hx_precedent`, `hx_remember` and `hx_memory`; its instructions now carry the 4-5 call workflow in tool names and the brief, so an agent needs no `--help` call and sees the workflow as native tools |
| Edit echo | `hx edit` prints the changed lines of each modified file (1 line of context, 70 lines per file, 160 in all) and says no diff, status or Read is needed to check them; `hx --help` step 4 drops `hx diff --stat` |
| Session dedupe | With `HX_SESSION` set (the MCP server sets it to the session's agent id), `hx code` names instead of reprinting definitions this session was already shown and that are unchanged since (`.hacx/memory/shown/`, 6 h); `--again` prints them. Without a session nothing is deduplicated, since agents share a working copy but not a context |
| Edit like an editor | Traces showed most failed `hx edit` calls quoting part of a line (as the built-in Edit tool allows), which whole-line matching refused. Now, when no whole-line match exists, the old text may be any substring of the definition (or file) that occurs exactly once (first line's indentation optional); more than once is an error naming the count. When nothing matches, the error shows the closest lines (≥ 50 % alike, numbered) to copy, so a fix needs no extra Read |
| Ranked TESTS | `hx explore` TESTS matched file stems and names as substrings (`main` matched `remaining`) and listed tests in path order, so the panel tests agents then hunted for were missing. Names now match as whole identifiers, with each file's class-style name (`notes_panel` → `NotesPanel`) added and common stems (`main`, `utils`, …) dropped; tests are ranked by the rarity (idf) of the names they use, +1.5 when the test's name has a task word, ×0.4 in tooling folders, hidden folders skipped; asserting lines are sampled first |
| `hx edit --help` | The final round's one costly follow-up run cut `hx --help` with `head -80`, missed the edit format at its end, found none under `hx edit --help` and fell back to 24 editor calls. The format, with a worked example, is now the `hx edit --help` text, and the workflow points there |

**Phase 8.6** (levers from traces, and the relation graph):

| Lever | What |
|---|---|
| Inline-sized output | Agent tools show ~30 KB of a command's output; past that it is saved to a file the agent reads back whole in an extra call (seen in 2 of 4 traced runs). Every text output now stops at a line before 28 KB (`HX_MAX_OUTPUT`, 0 = off) and says what was left out; `hx code` prints whole definitions while they fit and names the rest for one more call |
| `hx code FILE` | A bare file is a target: printed whole when short (≤ `--max-lines`), else its outline (definitions with line ranges and signatures). A target that fails no longer fails the others; it is named at the end |
| Edit + commit in one call | `hx edit -m MSG`, or end the script with `@@ commit` and the message lines (no shell quoting of the message). Edit scripts may be UTF-8 with or without BOM, or UTF-16 (Windows PowerShell's `Out-File`) |
| TESTS after an edit | `hx edit` ends with the test lines that use what it changed (modified/removed definitions by name, the script's file name and class-style name; comments skipped), so tests to update are named without a search |
| WIRING in `hx explore` | From the relation graph Studio draws: for the best files, every other file that imports or calls them (function:line → symbol), code users before tests, hubs (> 15 users) only counted, QA/tooling/debug users and generic names dropped; for tests, the asserts they make on objects built from that file (one step of assignments followed), i.e. the lines a change to it may break |
| Edit format in `hx --help` | Every traced run spent a call on `hx edit --help`; the format now ends the main help too |

Measured (first task, 3 cold runs each, input-token equivalents): before 8.6 375 k (one run left two tests failing); with the first four levers 429 k; with all of them 382 k (384 k, 382 k, 381 k), −45 % vs git's 693 k, every run updating the panel tests correctly. Requests per run fell from 17–20 to 16–17. What is left: a run costs ~80 k for the agent's fixed ~64 k setup, ~80 k for its output (the edit script and reasoning), and ~10 k per request; −60 % (≤ 277 k) needs about 7 requests, and agents still verify with reads and greps what the tools already showed. The MCP route (workflow in the server instructions, no help calls) is the next measurement.

**Known gaps** (next phases):
- Git following imports git's current branch only (other git branches are imported when checked out); a hacx branch that diverged from git needs a manual `hx merge git/<b>`; following is pull-only — hacx commits reach git with `hx git export`.
- Hub access is all-or-nothing per user (no per-repo permissions, no orgs within a hub); tags, marks and leases are not synced through the hub (leases are shown, not enforced, across machines).
- Live presence is hub-relayed long-polling (≈ 1 s latency), in-memory only (a hub restart drops sessions until they post again), and carries whole-file text per edit (≤ 256 KiB) rather than deltas.
- No hub web UI or hosted service; TLS needs a certificate you provide.
- LSP is per request (a server is started for each `hx calls`), and only call hierarchy is used; the Studio map still draws name-matched edges. No language server was installed on the dev machine, so it is tested against a scripted mock server only.
- Studio's editor saves whole files; there is no in-app diff/merge-conflict resolver beyond marker highlighting.
- Live-edit attribution is a heuristic (lease holder, else the single present agent); edits made while several agents are present without leases are unattributed.
- Rename detection needs an unchanged-enough body (≥ 70 % similar); rename + heavy edit in one change is still delete + add.
