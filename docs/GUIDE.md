# hacx usage guide

Everything hacx does, from installing it to running a team hub that publishes to GitHub. Each section stands on its own; the [Contents](#contents) jump straight to what you need. Every command also explains itself: `hx <command> --help`.

## Contents

1. [Install](#1-install)
2. [Start using it on a project](#2-start-using-it-on-a-project)
3. [Everyday version control](#3-everyday-version-control)
4. [Reading code](#4-reading-code)
5. [Changing code with `hx edit`](#5-changing-code-with-hx-edit)
6. [Working with AI agents](#6-working-with-ai-agents)
7. [Several agents at once: leases and lanes](#7-several-agents-at-once-leases-and-lanes)
8. [Merging, picking, patches and tags](#8-merging-picking-patches-and-tags)
9. [The daemon and hacx Studio](#9-the-daemon-and-hacx-studio)
10. [The self-hosted hub](#10-the-self-hosted-hub)
11. [Checkpoints: publishing to GitHub or GitLab](#11-checkpoints-publishing-to-github-or-gitlab)
12. [Claude and ChatGPT](#12-claude-and-chatgpt)
13. [Build profiles and conditional code](#13-build-profiles-and-conditional-code)
14. [Reference: configuration and environment](#14-reference-configuration-and-environment)
15. [Troubleshooting](#15-troubleshooting)

---

## 1. Install

hacx is three programs:

| Program | What it is | Who needs it |
|---|---|---|
| `hx` | The command line tool and the MCP server for agents | everyone |
| `hxd` | A small background daemon: live edit events, the API behind Studio | Studio users |
| `hxhub` | The self-hosted hub: shared repositories, live presence, checkpoints, the Claude/ChatGPT connector | one machine per team |

**From a release.** Each [release](https://github.com/feslean/hacx/releases) has:

- `hacx-cli-<version>-<platform>` archives with `hx`, `hxd` and `hxhub` for Windows (x86_64), Linux (x86_64) and macOS (Intel and Apple Silicon);
- hacx Studio installers (`.msi`/`.exe`, `.dmg`, `.deb`, `.rpm`, `.AppImage`); Studio ships with `hx` and `hxd` inside;
- `hacx-<version>-<platform>.mcpb`, the Claude Desktop extension.

Unpack the CLI archive and put the folder on your `PATH`:

```sh
# macOS / Linux
tar xzf hacx-cli-*.tar.gz && sudo cp hacx-cli-*/hx* /usr/local/bin/
```

```powershell
# Windows (PowerShell)
Expand-Archive hacx-cli-*.zip $env:USERPROFILE\.hacx; $d = (Get-ChildItem $env:USERPROFILE\.hacx -Directory)[0].FullName
[Environment]::SetEnvironmentVariable("Path", [Environment]::GetEnvironmentVariable("Path","User") + ";$d", "User")
```

On macOS, binaries downloaded from a browser are quarantined; clear it with `xattr -d com.apple.quarantine /usr/local/bin/hx*`.

**From source** (any platform with [Rust](https://rustup.rs)):

```sh
git clone https://github.com/feslean/hacx && cd hacx
cargo build --release            # target/release/hx, hxd, hxhub
```

Studio from source: `cd studio && npm ci && npm run tauri build`.

Check it: `hx --version`.

---

## 2. Start using it on a project

**An existing git project: nothing to do.** Run any `hx` command inside it:

```sh
cd my-project
hx status
```

The first command *adopts* the repository: it creates `.hacx/` next to `.git/`, imports the history (one time; seconds for most projects) and indexes the code. From then on hacx **follows git by itself**: commits, pulls and branch switches made with git are picked up the next time `hx` runs. `.hacx/` is added to `.git/info/exclude`, so git never sees it.

**A new project without git:**

```sh
hx init my-project && cd my-project
# write files…
hx commit -m "first"
```

Git is optional; a hacx repository is complete on its own. You can still publish it to GitHub later ([§11](#11-checkpoints-publishing-to-github-or-gitlab)).

**Getting hacx commits back into git.** Commits made with hacx stay in hacx until you export them:

```sh
hx git export      # writes every new hacx commit into git (SHA-stable, incremental)
git push
```

If you commit with git on top of hacx commits you hadn't exported, the two sides *diverge*; hx says so, and `hx merge git/main` joins them. Turn following off with `hx config git_sync off`.

`hx git import --from <path>` imports from a git repository elsewhere explicitly (`--branch`, `--into`).

---

## 3. Everyday version control

| Command | What it does |
|---|---|
| `hx status` | Changed files **and the functions/classes changed in each** |
| `hx diff [path…]` | Diff against the last change; `--stat` for a summary, `-s NAME` for one symbol; `hx diff A` (A → working copy), `hx diff A B` |
| `hx commit -m "msg"` | Record the working copy. There is no staging step: everything changed is committed. `--intent "why"` stores the reason separately, for `hx why` |
| `hx log -n 10` | Recent changes; `--symbols` lists what each touched, `-s NAME` filters to one symbol |
| `hx show <rev>` | One change: metadata, symbols, diff |
| `hx branch` / `hx branch NAME [--at REV]` | List branches / create one |
| `hx switch NAME` | Switch branch, keeping unrelated uncommitted edits |
| `hx merge REV` | Merge a branch or change (by symbol; [§8](#8-merging-picking-patches-and-tags)) |
| `hx chmod +x FILE` | Set the exec bit, also on Windows; recorded by the next commit |
| `hx config [KEY [VALUE]]` | Repository settings ([§14](#14-reference-configuration-and-environment)) |

**Revisions** are a change id prefix (`7424c4cb`), a change's stable id (`nxstvvnv…`, survives amends), a branch name, a tag, or `@` for the current change.

Every command takes `--json` for stable machine-readable output.

---

## 4. Reading code

These answer the questions agents (and people) ask, in one call each.

| Command | Answer |
|---|---|
| `hx explore <6-10 words>` | For a task: the best-matching definitions with source and callers, the tests that cover them (with their asserts), docs, the project's rules for agents, memory from earlier agents, and a **precedent**: the past change that did the same kind of thing, trimmed to its relevant parts |
| `hx code T1 T2 …` | Exact source of definitions. A target is `FILE::NAME` (`src/parse.rs::Parser::parse`), `FILE:LINE`, `FILE:START-END` (inclusive, numbered from 1), a bare `NAME`, or `FILE:` (the whole file if short, else its outline) |
| `hx code --stats T1 T2` | Reports delivered, deferred and cached targets, cached source bytes, stdout bytes and elapsed milliseconds on stderr. In MCP use `stats: true`. Counts describe this call only. Deferred or clipped definitions remain available on retry. |
| `hx precedent FILE::NAME` | The past change that last extended that code: a recipe for doing it again |
| `hx grep REGEX [path…]` | Matches grouped by the definition they are in (`-w`, `-i`, `-F`) |
| `hx symbols FILE` | Outline: every definition with its line range (`-g TEXT` filters) |
| `hx calls FILE::NAME` | Callers and callees; exact when a language server is installed (rust-analyzer, clangd, gopls, pyright, tsserver…), else by name |
| `hx why FILE::NAME` | Every change that touched that definition, with its intent |
| `hx origin FILE[:LINE]` | Which change last touched a line (or every line) |
| `hx heat` | Churn: the files and symbols that change most, most recently (`-n`, `--since 30d`, `--top`) |

Structural support covers C, C++, C#, Java, Kotlin, Scala, Go, Rust, Python, JavaScript, TypeScript, Ruby, PHP, Swift, Lua, Bash and GDScript. Other files are handled as text.

---

## 5. Changing code with `hx edit`

`hx edit` applies a whole change, any number of edits and new files, **in one call, all or nothing**, anchored by definition names instead of line numbers. It prints every changed line, so no diff or re-read is needed.

```sh
hx edit <<'EOF'
@@ change src/notes.py::add
<<<
    items.append(row)
===
    items.append(row)
    del items[:-20]
>>>
@@ insert-after src/notes.py::add

def clear(items):
    items.clear()
@@ create tests/test_clear.py
from notes import clear
@@ commit
Keep the 20 newest notes; add clear()
EOF
```

| Operation | Effect |
|---|---|
| `@@ create FILE` | The whole new file follows |
| `@@ append FILE` | Lines to add at the end |
| `@@ insert-after FILE::NAME` / `insert-before` | Lines to add next to that definition |
| `@@ replace FILE::NAME` | The whole new definition follows |
| `@@ delete FILE::NAME` | Remove that definition |
| `@@ change FILE::NAME` (or `FILE`) | Blocks of `<<<` old `===` new `>>>`; the old text must occur once there (whole lines or part of one; indentation may differ) |
| `@@ commit` | Last: the lines after it are the commit message (or use `hx edit -m MSG`) |

From a file: `hx edit -f change.hx`. Scripts may be UTF-8 or UTF-16, so PowerShell's `Out-File` works. If an edit doesn't apply, nothing is written; the error names the operation and shows the closest text to copy.

---

## 6. Working with AI agents

### Connect your agent

**Claude Code** (once, for every project):

```sh
claude mcp add --scope user hacx -- hx mcp
```

**Claude Desktop**: install the `.mcpb` extension from the release (double-click) and pick your project folders. See [CONNECTOR.md](CONNECTOR.md).

**Any other MCP client** (Cursor, Windsurf, Zed, …): a stdio server with command `hx` and arguments `["mcp"]`. To serve several projects from one server: `hx mcp --project ~/code` (each folder is a repository or a folder of repositories; tools then take a `project` argument and `hx_projects` lists them).

**Without MCP**: tell the agent to use the `hx` CLI. `hx --help` starts with a five-step workflow written for agents.

### Tell the agent to use it

Put this in your global or project instructions (for Claude Code, `~/.claude/CLAUDE.md`):

```markdown
Projects with a `.hacx` folder are versioned with hacx. Use the hacx MCP tools
(hx_explore, hx_code, hx_edit, hx_commit, hx_remember…) instead of git and instead
of reading files one by one. Commit with hx_commit, not git.
```

And give it the project's summary where it's cached once per session:

```sh
hx brief --write        # layout, rules for agents and memory → CLAUDE.md (or a file you name)
```

### The workflow (what the server tells the agent)

1. `hx_explore` with words from the task: code, tests, rules, memory, precedent.
2. `hx_code` for any other definitions, all in one call.
3. `hx_edit` with every edit (and `message` to commit in the same call).
4. Run the project's own steps (tests, string extraction), `hx_commit`, then `hx_remember` what the next agent should know.

Fewer, bigger calls are the point: each tool call re-reads the agent's whole context.

### Memory that outlives the session

| Command | Use |
|---|---|
| `hx remember "text" --about FILE::NAME …` | A fact for future agents, anchored to code; `hx explore` shows it, marked when that code has changed since |
| `hx memory` / `hx memory --forget ID` | List / remove facts |
| `hx mark "done X" --next "do Y"` | A work-in-progress checkpoint |
| `hx marks` / `hx resume` | List marks / pick up where you (or a lane) left off, in one compact answer |

### Project rules for agents

Choose analysis depth separately from response size. For example, `hx explore --detail compact --budget 900 payment retry invoice queue handler tests` returns ranked locations and snippets without computing the global graph or precedent. Use `--detail full` for the wider analysis and increase `--budget` if sections are clipped. The default `auto` chooses compact through 1,500 tokens and full above that. The default budget is 7,000. Budgets estimate tokens from UTF-8 bytes, so exact counts vary by model. MCP `hx_explore` accepts the same `detail` and `budget` fields. Each request runs a fresh search.

`hx explore` and `hx brief` include the project's rules (from `CLAUDE.md`, `AGENTS.md` and similar): how strings are registered for translation, how tests are written, what to run before committing. Write them once; every agent gets them in its first call.

---

## 7. Several agents at once: leases and lanes

**Leases** warn (or block) before two agents edit the same code:

```sh
hx claim src/api.rs::handle      # or a whole file
hx who                            # who holds what, and what each lane is doing
hx release src/api.rs::handle     # or --all
hx config leases block            # refuse commits over someone else's lease (default: warn)
```

Agents are identified by `--as NAME`, `HX_AGENT`, the lane's agent, or the author. The MCP server gives each session its own identity automatically.

**Lanes** give each agent its own working folder on its own branch, following a shared branch:

```sh
hx lane new fix-login --agent claude-1     # branch lane/fix-login + .hacx/lanes/fix-login
cd .hacx/lanes/fix-login                   # (or pass the path as `workspace` to MCP tools)
hx lane sync                               # pull in what landed on main; overlaps reported early
hx lane land                               # sync, then put the lane's changes on main
hx lane list                               # how far ahead/behind each lane is
hx lane rm fix-login
```

Lanes share the repository's storage, so creating one is instant and costs no disk for history.

---

## 8. Merging, picking, patches and tags

**Merges work by definition, not by line.** Two changes to *different* functions in the same file never conflict. When both sides change the same function, the conflict names it, leaves diff3 markers in that function only, and shows what each side's change was for. Resolve, then `hx commit`. `hx merge --abort` abandons it.

| Command | Use |
|---|---|
| `hx merge REV` | Merge a branch or change into the current one |
| `hx pick REV` | Apply one change from elsewhere and commit it (a cherry-pick by symbol) |
| `hx patch create REV -o fix.hxpatch` | A portable patch anchored to definitions, so it applies after unrelated code moved |
| `hx patch apply fix.hxpatch [--check] [--commit]` | Apply one |
| `hx tag new v1.2 [-m msg] [--base v1.1] [-p PROFILE]` | Tag a change; the tag records its **patch stack** since the base tag |
| `hx tag list` / `show` / `diff A B` / `export` | Tags, a tag's stack, the patches in one but not the other (matched across picks), the stack as patch files |

---

## 9. The daemon and hacx Studio

`hxd` watches a working copy and turns file saves into symbol-level events ("agent X changed `Parser::parse`"). It also serves the local API Studio uses. Studio starts it for you; to run it yourself: `hxd --repo PATH`.

```sh
hx daemon            # is it running, on which port
hx watch             # follow live edits in the terminal (--once: the next batch)
```

**hacx Studio** is the desktop app for the people supervising agents:

- the project map in 2D and 3D (components, files and functions, with import and call edges);
- live agents: which files and functions each is editing right now;
- right-click any API or relation to open the function locked to its definition, or caller and callee side by side;
- history timeline, churn heatmap, line → change;
- **Checkpoints** (in History): the publish timeline, outside work to merge, open pull/merge requests, Preview/Publish;
- **Organization**: every repository, branch, machine and agent on your hub, live.

Open a project folder in Studio; it adopts and indexes it like `hx` does.

---

## 10. The self-hosted hub

The hub is how a team shares hacx repositories: push, fetch, pull and clone, plus **live presence** (who, human or agent, is editing what, right now). It's one program, `hxhub`, running on one machine your team can reach: a spare PC, a home server, a cloud VM, or your own computer. No SaaS; the code stays on that machine.

```
   alice's laptop ─┐                      ┌─ GitHub / GitLab (optional, §11)
   bob's laptop  ──┼──►  hxhub (one machine) ──┤
   Claude/ChatGPT ─┘      :7420                └─ Studio "Organization" view
```

### 10.1 Set up the hub (the admin, once)

**Step 1: pick the machine.** Anything that stays on while the team works. Copy `hxhub` (and `hx`, for the Claude/ChatGPT connector) onto it ([§1](#1-install)).

**Step 2: create a folder for its data and one user per person.**

```sh
hxhub --data ~/hxhub-data user add alice
#   hxhub: token for alice (shown once; a new `user add` replaces it)
#   hxt_3f9c…            ← send this to alice privately
hxhub --data ~/hxhub-data user add bob
```

A token is that person's password for the hub. Send each one privately (a password manager, a direct message), never in a shared channel. If one leaks, run `user add` for that person again: the old token stops working at once.

**Step 3: make it reachable.** Pick the option that matches where your team is:

| Your team is… | Do this | Teammates use the address |
|---|---|---|
| on the same office/home network | `hxhub --data ~/hxhub-data serve --listen 0.0.0.0:7420` and allow port 7420 in the machine's firewall | `http://<machine's LAN IP or name>:7420` |
| anywhere, and you use Tailscale (or another VPN) | the same command; everyone joins the tailnet | `http://<machine's tailnet name>:7420` |
| anywhere, over the internet | a domain pointing at the machine, and HTTPS (below) | `https://hub.example.com` |

For the internet, the simplest HTTPS is a reverse proxy that gets certificates by itself. With [Caddy](https://caddyserver.com), a `Caddyfile` of two lines:

```
hub.example.com {
    reverse_proxy 127.0.0.1:7420
}
```

and the hub listening only locally: `hxhub --data ~/hxhub-data serve` (default `127.0.0.1:7420`). Or give the hub a certificate itself: `serve --listen 0.0.0.0:443 --tls-cert fullchain.pem --tls-key privkey.pem`. Without a domain, a tunnel works too (Cloudflare Tunnel, `tailscale funnel 7420`, ngrok).

Never expose plain `http://` to the internet: tokens travel with every request. The hub warns you if you try.

**Step 4: keep it running.** Run the `serve` command as a service so it survives reboots: a systemd unit on Linux, a launchd job on macOS, a scheduled task or NSSM service on Windows. Back up the `--data` folder; it is the team's copy of every repository.

**Step 5: tell each teammate three things:** the hub address, a repository name (`org/project`, e.g. `acme/app`; any name you like, it's created on the first push), and their token.

Managing users later:

```sh
hxhub --data ~/hxhub-data user list
hxhub --data ~/hxhub-data user add alice --publisher   # may also publish checkpoints (§11)
hxhub --data ~/hxhub-data user publisher bob on|off
hxhub --data ~/hxhub-data user rm bob                  # access ends immediately
```

Changes take effect without a restart. Every user can read and push every repository on the hub (no per-repository permissions yet), so run one hub per group that should see the same code.

### 10.2 Connect to the hub (each teammate)

Each teammate needs hacx installed ([§1](#1-install)) and the three things from step 5. Then **one** of:

**A. Put an existing project on the hub** (whoever has the code first):

```sh
cd my-project
hx remote add origin https://hub.example.com/acme/app --token hxt_3f9c…
hx push
#   pushed d7ad6594a21a → origin/main
```

**B. Get a project that's already on the hub** (everyone else):

```sh
hx clone https://hub.example.com/acme/app --token hxt_8b21…
cd app
```

That's the whole setup. From then on:

```sh
hx pull        # get teammates' work (fetch + merge)
# …work, hx commit…
hx push        # share yours
```

What to expect:

- `hx push` only fast-forwards. If a teammate pushed first you get `fetch and merge first`: run `hx pull` (merges by function, so edits to different functions never conflict), then push again.
- `hx fetch` alone downloads without merging: the hub's branches appear as `origin/main`, `origin/feature-x`; merge one with `hx merge origin/feature-x`. With Studio (or `hxd`) running, `main` and your branch are fetched for you as soon as someone pushes and pulled when that can't disturb anything ([§10.3](#103-live-presence-background-fetch-and-auto-pull)); otherwise `hx pull` merges.
- Push another branch with `hx push -b feature-x`.
- The token is stored in `.hacx/remotes.json` on your machine only (never committed, never exported to git). To keep it out of files entirely, skip `--token` and set `HX_HUB_TOKEN` in your environment.
- Commits carry your own name: set it once with `hx config user "Bob <bob@example.com>"` (default: your git name and email).
- `missing or unknown token` means the token was mistyped or reissued: ask the admin for a new one and run `hx remote add origin <url> --token <new>`.

**With hacx Studio:** open the project folder; once it has a remote, the **Organization** view shows everyone working on the hub's repositories, live.

**With agents:** nothing changes. Claude Code and other agents keep using `hx mcp` on your machine; you push when the work is ready. To let claude.ai or ChatGPT work on the hub directly, see [§12](#12-claude-and-chatgpt).

### 10.3 Live presence, background fetch and auto-pull

With a remote that has a token, `hxd` (started by Studio, or by hand) joins the hub's live channel automatically. Everything below happens within a second or two, with no polling:

- **Presence:** it publishes which files and functions you and your agents are editing, and receives everyone else's. Studio's **Organization** view shows every repository, branch, machine and agent, with live edit badges; click one to see that person's current text of the file.
- **Teammates' pushes arrive by themselves:** when someone pushes to `main` or to the branch you're on, hxd fetches it right away, so `origin/main` is always current.
- **And are pulled when that's safe:** if they're for the branch you're on, hxd then fast-forwards it, and Studio's history shows them at once (*"Pulled 2 changes by bob into main"*). When it can't do that safely, nothing moves: Studio shows *"bob pushed 2 changes to main: run `hx pull` to merge them"* with the reason, and `hx status` says the same.

**Auto-pull only fast-forwards, and only when nothing can be disturbed.** It skips the pull, and says why, when:

| Situation | Why it waits for you |
|---|---|
| Your branch has changes the hub doesn't | That's a real merge, which may need you: `hx pull` |
| A merge is in progress | Finish or abort it first |
| You have uncommitted edits in a file the pull changes | Your edit is never overwritten (edits in other files are fine) |
| Someone holds a lease (claim) on a file the pull changes | An agent is working there; the file won't change under it |
| A fetch, pull or push is running | Yours wins; the next push tries again |

Files a pull writes aren't announced to the team as your edits. `hx config auto_pull off` keeps the background fetch but never moves your branch.

**Background fetch itself never merges.** It only downloads, and only updates the hub's copy of your followed branches (`origin/main`, `origin/<your branch>`). The cautions it takes:

| Risk | Safeguard |
|---|---|
| Changing your work | Writes only objects (never overwritten) and `origin/<followed branch>`; never a local branch, HEAD or a file |
| Racing a fetch, pull or push you run | A per-repository fetch lock (`.hacx/fetch.lock`); the background fetch never waits for it: if you're fetching, yours wins and it retries a few seconds later |
| A branch vanishing under you | It never removes `origin/*` branches the hub deleted; only a fetch you run does |
| Downloading everything | Only the branch you're on and `main`; other branches arrive when you `hx fetch` |
| Every machine hitting the hub at once | A random 0.5–2.5 s delay, pushes batched into one fetch, failures back off |
| Agents acting on it | The agent instructions say never to pull or merge `origin/*` unless asked (auto-pull is hxd's, under the rules above) |

Turn it off per repository with `hx config auto_fetch off`. Without hxd running (command line only), fetch by hand as usual: `hx fetch` or `hx pull`.

Nothing is published or fetched without a remote and a token.

### 10.4 What the hub does not do

It does not run CI or host a web page for browsing code. Keep GitHub or GitLab for that, and publish to them from the hub with checkpoints ([§11](#11-checkpoints-publishing-to-github-or-gitlab)).

---

## 11. Checkpoints: publishing to GitHub or GitLab

Checkpoints put your hacx history on GitHub or GitLab **as a clean, append-only series of commits**: one commit per checkpoint (or every change, with full history), always a fast-forward, never forced. Work that reaches the remote another way (a pull request merged on GitHub, a direct push) is detected and imported as a branch to merge, never overwritten. The full design is in [CHECKPOINTS.md](CHECKPOINTS.md).

### Without a hub (one person)

```sh
hx checkpoint config --url git@github.com:acme/app.git      # once; default: the git remote "origin"
hx checkpoint -m "Login with passkeys" --dry-run             # preview
hx checkpoint -m "Login with passkeys" [--tag v1.4]
hx checkpoint list                                           # the timeline
hx checkpoint show 3                                         # one checkpoint, with its GitHub link
```

Options for `config`: `--branch` on the remote, `--source` hacx branch, `--full` (every change one to one) or `--squash` (default), `--forge github|gitlab|other` (needed for self-hosted GitLab), `--ssh-key` for a deploy key. Credentials come from your own git/ssh setup, or `HX_CHECKPOINT_TOKEN`.

### Through the hub (a team)

The hub becomes the **only writer** to the GitHub/GitLab repository, so pushes never race:

```sh
# admin, once per repository
hxhub mirror add acme/app --url git@github.com:acme/app.git --ssh-key /srv/keys/app   # or --token-file
hxhub mirror keygen acme/app       # or: make a deploy key and print the public half to register
hxhub mirror test acme/app         # can the hub reach and write the remote?
hxhub mirror webhook acme/app      # optional: react to pushes/PRs at once instead of polling
hxhub mirror api-token acme/app TOKEN_FILE   # optional: lets the hub close PRs/MRs it published
hxhub mirror set acme/app --auto daily       # optional: automatic checkpoints
hxhub user publisher alice on
```

Then anyone connected to the hub, with the publisher role, publishes with the same `hx checkpoint -m "…"` (or Studio's Publish button). Pull requests (GitHub) and merge requests (GitLab) are imported as `github/pr/<n>` / `gitlab/mr/<n>` branches: merge them with `hx merge origin/github/pr/12`; after the next checkpoint the hub comments and closes them.

**Rebuilding a lost hub:** on a new hub, `hxhub mirror add …` then `hxhub mirror restore acme/app` brings back the branch and the checkpoint record from the remote.

**Credentials and safety:** deploy keys with write access to one repository, or fine-grained tokens limited to one repository; host keys pinned per mirror; secrets stored owner-only; webhook deliveries verified by signature. Details in [CHECKPOINTS.md §8](CHECKPOINTS.md).

---

## 12. Claude and ChatGPT

| Way | Where it runs | For |
|---|---|---|
| `hx mcp` | your machine | Claude Code, Cursor and other coding agents |
| Claude Desktop extension (`.mcpb`) | your machine | Claude Desktop, one click, on the folders you pick |
| Hub connector (`https://your-hub/mcp`) | your hub | claude.ai (web, desktop, mobile) and ChatGPT, for the whole team |

**Hub connector setup:** run the hub reachable over HTTPS and add `--public-url`:

```sh
hxhub serve --listen 0.0.0.0:443 --tls-cert … --tls-key … --public-url https://hub.example.com
```

Then each person adds `https://hub.example.com/mcp` as a custom connector (Claude: *Settings → Connectors*; ChatGPT: *Settings → Apps & Connectors → Advanced → Developer mode*), and signs in once by pasting their hub token on the hub's own page. Each conversation works on its own branch; `hx_land` puts the work on `main`; `hx_checkpoint` publishes (publishers only). Full guide and security model: [CONNECTOR.md](CONNECTOR.md).

---

## 13. Build profiles and conditional code

For C/C++/C# (`#if`/`#ifdef`) and Rust (`#[cfg]`): describe your builds in a versioned `hacx.builds.toml`, and hacx (and Studio) show which code each build compiles out.

```toml
[profile.release]
description = "Linux release build"
defines = { NDEBUG = "1", USE_SIMD = "1" }
undefines = ["TRACE"]
strict = true                       # unknown macros count as undefined
compile_commands = "build/compile_commands.json"   # merge per-file -D/-U flags

[profile.dev]
cfg = ["windows", "test", 'target_os = "windows"']
features = ["serde"]
```

```sh
hx builds                            # the profiles
hx cond src/net.c -p release         # which regions are active / compiled out / unknown
hx cond -p release                   # a summary over the whole project
```

---

## 14. Reference: configuration and environment

**Repository settings** (`hx config KEY VALUE`, stored in `.hacx/config.json`):

| Key | Values | Meaning |
|---|---|---|
| `user` | `"Name <email>"` | Author for commits (default: git's `user.name`/`user.email`) |
| `eol` | `keep` (default), `lf` | Line endings on commit |
| `leases` | `warn` (default), `block` | What committing over someone else's lease does |
| `git_sync` | `on` (default), `off` | Follow a git repository in the same folder |
| `auto_fetch` | `on` (default), `off` | Let hxd fetch teammates' pushes to `main` and your branch in the background ([§10.3](#103-live-presence-background-fetch-and-auto-pull)) |
| `auto_pull` | `on` (default), `off` | After a background fetch, fast-forward the branch you're on when nothing can be disturbed ([§10.3](#103-live-presence-background-fetch-and-auto-pull)) |

**Environment** (`hx`):

| Variable | Meaning |
|---|---|
| `HX_AGENT` | This agent's identity (leases, marks) |
| `HX_AUTHOR` | Commit author, overriding config |
| `HX_HUB_TOKEN` | Hub token when the remote has none stored |
| `HX_NO_GIT_SYNC=1` | Don't follow git for this command |
| `HX_CHECKPOINT_TOKEN` (`_USER`) | HTTPS token for publishing checkpoints without a hub |

**Environment** (`hxhub`):

| Variable | Meaning |
|---|---|
| `HXHUB_PUBLIC_URL` | Same as `--public-url`: turns the Claude/ChatGPT connector on |
| `HXHUB_HX` | Path of the `hx` binary the connector runs (default: next to `hxhub`, then `PATH`) |
| `HXHUB_MIRROR_POLL` | Seconds between looks at each mirror's remote (default 300) |
| `HXHUB_AUTO_EVERY` | Seconds instead of hourly/daily for automatic checkpoints (testing) |
| `HXHUB_API_BASE` | A stand-in GitHub/GitLab API (testing) |

**Files:**

| Path | Contents |
|---|---|
| `.hacx/` | The repository: objects, branches, index, config, leases, marks, lanes; `remotes.json` (hub tokens) and `checkpoints/` (records) |
| `hacx.builds.toml` | Build profiles (versioned) |
| `<hub data>/users.json` | Hub users (token hashes, publisher role) |
| `<hub data>/repos/<org>/<name>/` | Hub repositories |
| `<hub data>/mirrors/<org>/<name>/` | Mirror settings and secrets (owner-only) |
| `<hub data>/connector/` | Connector clients, sign-ins (hashed) and conversation lanes |

---

## 15. Troubleshooting

| Symptom | Cause and fix |
|---|---|
| `fetch and merge first` on `hx push` | Someone pushed before you: `hx pull`, then push again |
| `diverged` after a git commit | hacx commits weren't exported before committing with git: `hx merge git/main` |
| My hacx commits aren't on GitHub | Export them: `hx git export && git push`, or publish a checkpoint |
| `missing or unknown token` | The token was reissued (`hxhub user add` again) or mistyped: `hx remote add origin URL --token NEW` |
| A checkpoint says work reached the remote another way | Merge the branch it names (e.g. `hx merge origin/github/main`), then publish again |
| `may not publish checkpoints` | A hub admin runs `hxhub user publisher NAME on` |
| `another fetch is running in this repository` | A fetch, pull or push is still running; if none is, the lock was left by a crash: delete `.hacx/fetch.lock` (it is also taken over by itself after ten minutes) |
| Studio shows no one in Organization | The repository has no remote with a token, or `hxd` isn't running (`hx daemon`) |
| Calls are matched by name, not exact | Install the language's server (rust-analyzer, clangd, gopls, pyright, typescript-language-server) |
| The agent still uses git | Add the instruction from [§6](#tell-the-agent-to-use-it) to its instructions file, and check the MCP server is registered (`claude mcp list`) |
