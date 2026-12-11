# hacx

*human-agent collaborative experience*

**Version control built for AI coding agents, with a visual cockpit for the humans working beside them.**

| 🪙 Tokens | ⏱️ Time | 💵 Cost per task |
|:---:|:---:|:---:|
| **−55%** | **−42%** | **−48%** |

On the same task with the same model, an agent working through hacx spent **55% fewer tokens** and finished **42% faster** than with a conventional versioning tool. Agents pay for every tool call by re-reading their whole context, so hacx answers in fewer, better-aimed calls: one call to understand the code, one to change it. See [the numbers](#the-numbers).

![hacx demo: hx explore gathers the rules, precedent, wiring, code and tests for a task in one call, then hx edit applies three edits across two files and commits in one call](docs/demo.gif)

```
hx explore login rate limit tests # one call: the code, its callers, its tests, the project's rules
hx code src/auth.rs::login        # any extra definitions, in one call
hx edit -f change.hx -m "..."     # every edit and new file at once, then commit
```

---

## Contents

- [Why a new versioning tool?](#why-a-new-versioning-tool)
- [The numbers](#the-numbers)
- [How hacx cuts tokens](#how-hacx-cuts-tokens)
- [How hacx cuts time](#how-hacx-cuts-time)
- [Why adopt it](#why-adopt-it)
- [hacx Studio](#hacx-studio)
- [Teams: a self-hosted hub, published to GitHub](#teams-a-self-hosted-hub-published-to-github)
- [Claude and ChatGPT](#claude-and-chatgpt)
- [Getting started](#getting-started)
- [Command overview](#command-overview)
- [Supported languages](#supported-languages)
- [How we measure](#how-we-measure)

**Full documentation:** the [usage guide](docs/GUIDE.md) covers every feature, step by step.

---

## Why a new versioning tool?

Conventional versioning tools were designed for people reading diffs in a terminal. They think in **lines and files**. An AI agent thinks in **functions, classes and the places that call them**, and it pays for every byte it reads.

The bill comes from how agents work. Every time an agent calls a tool, the model re-reads its **whole context**: the system prompt, the task, and every earlier tool output. A session of 50 small calls (`grep`, open a file, read 40 lines, open another, edit one line, check the diff...) reads the same growing context 50 times. Most of an agent's cost is that re-reading, not the code it writes.

So the most effective way to save tokens is **fewer, better-aimed calls**. hacx is a versioning tool shaped around that:

- it understands your code's structure (symbols, callers, tests);
- it answers the questions agents actually ask in one call;
- it applies a whole change in one call.

---

## The numbers

Each setup did one real feature task on a real project: a Godot game, about 1 GB, with thousands of files, translations and a headless test suite. The model was the same each time (Claude Opus 5.5), with 3 cold runs per setup and no memory from earlier runs.

| Setup | Avg. cost (input-token equivalents) | Avg. tool round-trips | Avg. wall time | Avg. $ per task |
|---|---|---|---|---|
| Conventional versioning tool + shell | 787 k | 49 | 4 min 18 s | $2.59 |
| **hacx CLI** | **364 k (−54%)** | **17** | **3 min 02 s (−29%)** | **$1.44 (−44%)** |
| **hacx MCP server** | **353 k (−55%)** | **25** | **2 min 28 s (−42%)** | **$1.35 (−48%)** |

All nine runs delivered the feature and committed it: new module, hook into the existing input handler, persistence, a UI section, translation strings, a new test, and existing tests kept valid.

---

## How hacx cuts tokens

Each lever below came from reading real agent traces and removing a round-trip or a wasted read.

### 1. `hx explore`: one answer instead of a search session

Normally an agent starts by searching, opening, scrolling and searching again, usually 10 to 20 calls before it writes anything. `hx explore <a few words from the task>` returns, in **one** response sized to fit inline:

- **CODE**: the best-matching definitions with their source. Long ones show only the matching lines.
- **WIRING**: from hacx's relation graph, every file that imports or calls the best matches, as `function:line → symbol`. This shows where a new feature has to be hooked in.
- **Tests**: which tests cover that code, and the **exact assert lines** that check what it builds. For example, `L283 require(... empty_texts.size() == 8 ...)`. If your change adds a label, you know which test counts labels before you break it.
- **RULES**: the project's own instructions for agents, such as how to register a translatable string or how tests are written.
- **PRECEDENT**: the past change that did the same kind of thing, trimmed to its relevant parts. It is a recipe that shows every file such a change touched.
- **MEMORY**: notes earlier agents left about this code (see `hx remember`).

### 2. Symbol addressing: read a function, not a file

`hx code file.gd::add other.rs::Parser::next` prints exactly those definitions in one call: by name, by `file:line`, or a whole short file (a long one comes back as an outline with line ranges). The agent never reads 300 lines to find the 20 it needs, and it never pages through a file in chunks.

### 3. `hx edit`: a whole change in one call

With ordinary editing tools, every edit is a separate call, and most need a read first so the tool can match the text. Ten edits cost twenty round-trips.

`hx edit` takes one script with every edit and new file, **anchored to definition names** (`@@ replace file::name`, `@@ insert-after file::name`, `@@ change file::name` with old → new blocks). Because hacx knows where each definition starts and ends, no read is needed first. The edit is **all-or-nothing**: if one hunk doesn't apply, nothing is written, the error names the hunk, and the agent resends the same script with that one hunk fixed.

The output then:

- prints every changed line, so no separate diff or status check is needed;
- lists the **test lines that use what you just changed**, so tests to update are named without a search;
- can **commit in the same call** (`-m "message"`, or end the script with `@@ commit`).

### 4. Output sized for agents

Agent tools show about 30 KB of a command's output inline. Past that, the output is saved to a file the agent must read back in an extra call. Every hacx output stops cleanly before that limit and says what was left out and how to get it. Commands that take several targets keep going when one target fails and report it at the end, instead of failing the whole call.

### 5. Structure-aware status and diffs

`hx status` reports **which functions changed**, not just which files: `~ function _render L184-306`. Diffs can be scoped to one symbol. An agent checking its work reads a short summary instead of a full diff.

### 6. Memory that outlives the session

`hx remember "Draft notes live in notes.json under 'own_notes'" --about notes.gd::add` stores a fact **anchored to code**. The next agent that explores that code sees it, and it is marked stale automatically when the code changes. Knowledge an agent spent tokens learning isn't lost when its session ends.

`hx mark` / `hx resume` do the same for work in progress: a compact checkpoint of what's done and what's next, ready to hand to a fresh session.

### 7. Native tools over MCP

`hx mcp` serves all of the above as native tools (`hx_explore`, `hx_code`, `hx_edit`, `hx_commit`...), with the workflow in the server instructions. The agent spends no calls reading `--help` and has no shell quoting to get wrong.

---

## How hacx cuts time

Wall time follows round-trips. Each tool call is a full model turn, with latency, generation and re-reading of the context. Going from about 49 round-trips to 17–25 is the biggest time saving.

Smaller effects add up too:

- **Less to generate.** Edits anchored by name don't repeat surrounding context, and one edit script replaces many small edit calls.
- **Less to read per turn.** Each response holds what was needed, so later turns re-read a smaller context.
- **Fewer failed attempts.** All-or-nothing edits never leave a half-applied change to debug. Knowing which tests assert what avoids breaking them and having to go back.
- **No shell detours.** No piping searches through `head`, no quoting a commit message through three layers of shell.

---

## Why adopt it

**If agents write a meaningful share of your code, your versioning tool is now part of your AI bill.** hacx about halves that bill and shortens every task.

Beyond cost:

- **Multiple agents, one repository.** `hx claim file::function` leases a symbol so other agents are warned (or blocked, by policy) before they touch it. `hx who` shows who holds what. Per-agent **lanes** follow a shared branch so conflicts surface early.
- **Merges that understand code.** Two agents editing **different functions in the same file** never conflict, because hacx merges at the level of definitions, not lines. When both change the same function, the conflict is reported per symbol, with both versions and what each change was for.
- **History you can ask questions of.** `hx why file::function` lists every change that touched a function and why. `hx origin file:line` jumps from a line to the change that last touched it.
- **No staging step.** `hx commit` records the working copy as it is; there is no index to forget to update.
- **Portable patches.** `hx patch` produces patches anchored to symbols, so they still apply after unrelated code moved around them.
- **No migration cliff.** hacx adopts an existing repository automatically on first use, history included, and keeps following it. Your hosting, CI and teammates' clones keep working while you try it on one project.
- **Self-hosted collaboration.** `hxhub` is a small self-hosted hub for push, fetch and clone, plus live *presence*: who (human or agent) is editing which file right now, across the organization. There is no SaaS dependency.

---

## hacx Studio

A desktop app for the humans supervising agents:

![hacx Studio: a file's 3D planetary system, lineage replaying commits across it, and Claude, Codex and Gemini agents shown live on the files they are editing](docs/studio.gif)

- **Project map, in 2D and 3D**: components, files and functions as a graph, with edges for imports and calls.
- **Live agents**: see which files and functions each agent is editing as it happens, and click through to the code.
- **Right-click any API or relation**: open the function **locked** to its definition, or the **caller and the callee side by side**, with the call line highlighted.
- **History timeline and churn heatmap**: which code changes most, and when.
- **Line → change**: from any line to the change, intent and checkpoint behind it.
- **Organization view**: every repository, branch, machine and agent on your hub, with live edit badges.
- **Checkpoints**: the publish timeline, outside work to merge, open pull requests, and a Publish button.

---

## Teams: a self-hosted hub, published to GitHub

`hxhub` is one small program a team runs on any machine it can reach: a spare PC, a VM, a home server. It holds the team's repositories and shows who is editing what, live. Teammates' pushes arrive in the background as soon as they happen, and your branch fast-forwards to them when nothing of yours is in the way (never a merge: that waits for `hx pull`). Nothing goes through a third party.

```sh
# the admin, once
hxhub user add alice                         # prints alice's token
hxhub serve --listen 0.0.0.0:7420            # behind HTTPS for the internet

# each teammate
hx clone https://hub.example.com/acme/app --token hxt_…
hx pull   # …work, commit…   hx push
```

**Checkpoints** keep GitHub or GitLab as the public face of the project without push races: the hub is the only writer, and each `hx checkpoint -m "…"` publishes one clean commit, always a fast-forward, never forced. Pull requests are merged on the hub and closed for you; work that reaches GitHub another way is detected and merged, never overwritten. SSH deploy keys, pinned host keys and signed webhooks are built in.

Step-by-step setup: [usage guide §10–11](docs/GUIDE.md#10-the-self-hosted-hub). Design: [CHECKPOINTS.md](docs/CHECKPOINTS.md).

---

## Claude and ChatGPT

- **Claude Code and other coding agents:** `claude mcp add --scope user hacx -- hx mcp`, once, for every project.
- **Claude Desktop:** a one-click extension (`.mcpb`) in each release; pick the folders to work on.
- **claude.ai and ChatGPT:** the hub serves the same tools as a custom connector at `https://your-hub/mcp`, with OAuth sign-in. Each conversation works on its own branch; landing and publishing go through the hub's usual checks.

Details: [CONNECTOR.md](docs/CONNECTOR.md).

---

## Getting started

**Download** a build from [Releases](https://github.com/feslean/hacx/releases): the command line tools (`hx`, `hxd`, `hxhub`) for Windows, Linux and macOS, hacx Studio installers, and the Claude Desktop extension. Put `hx` on your `PATH` ([install details](docs/GUIDE.md#1-install)).

**Or build from source** (Rust):

```sh
git clone https://github.com/feslean/hacx && cd hacx
cargo build --release
# target/release/hx (CLI and MCP server), hxd (daemon), hxhub (team hub)
```

Use it in an existing project. There's no import step: the first command adopts the repository and its history.

```sh
cd my-project
hx status
hx explore "the words of your task"
```

Give it to an agent through MCP by adding this to your agent's MCP config (for Claude Code, a `.mcp.json` in the project):

```json
{
  "mcpServers": {
    "hacx": { "type": "stdio", "command": "/path/to/hx", "args": ["mcp"] }
  }
}
```

Or tell the agent to use the CLI. `hx --help` opens with a five-step workflow written for agents.

For Claude and ChatGPT: each release has a **Claude Desktop extension** (`.mcpb`, one click, works on the folders you pick), and a self-hosted hub serves the same tools as a **custom connector** for claude.ai and ChatGPT, with OAuth sign-in and one branch per conversation. See [docs/CONNECTOR.md](docs/CONNECTOR.md).

To put a stable project brief (layout, rules, memory) where agents load it once and cache it:

```sh
hx brief --write    # writes it into CLAUDE.md
```

---

## Command overview

| Reading code | |
|---|---|
| `hx explore <words>` | Code, callers, wiring, tests and their asserts, rules, precedent and memory for a task |
| `hx code <file::name> ...` | Exact definitions, a `file:line`, or a short file / outline |
| `hx precedent <file::name>` | The past change that last extended that code, trimmed |
| `hx grep <regex>` | Hits grouped by the function they are in |
| `hx symbols <file>` | Outline of every definition with line ranges |
| `hx calls <symbol>` | Callers and callees (exact via a language server when installed) |

| Changing code | |
|---|---|
| `hx edit` | Every edit and new file in one all-or-nothing script; can commit too |
| `hx status` / `hx diff` | Changed files **and functions**; diffs per symbol |
| `hx commit -m` | Record the working copy (no staging step) |

| Coordination and memory | |
|---|---|
| `hx claim` / `hx release` / `hx who` | Leases on files or functions |
| `hx lane` | Per-agent workspaces following a shared branch |
| `hx remember` / `hx memory` | Facts for the next agent, anchored to code |
| `hx mark` / `hx resume` | Work-in-progress checkpoints |
| `hx why` / `hx origin` | History of a function / of a line |

| Sharing | |
|---|---|
| `hx push` / `hx fetch` / `hx pull` / `hx clone` | Sync with a self-hosted `hxhub` |
| `hx merge` / `hx pick` / `hx patch` | Structure-aware merging and portable patches |
| `hx checkpoint -m` / `list` / `show` | Publish to GitHub or GitLab: one clean commit, never forced |
| `hx git export` | Write hacx commits into the git repository it follows |

| Agents | |
|---|---|
| `hx mcp` | Every command above as MCP tools (`--project DIR` for several repositories) |
| `hx brief --write` | The project summary agents load once, into CLAUDE.md |

The [usage guide](docs/GUIDE.md) covers every command and option.

Every command accepts `--json` for stable, machine-readable output.

---

## Supported languages

Structural support (symbols, outlines, symbol-anchored edits and merges) via tree-sitter covers C, C++, C#, Java, Kotlin, Scala, Go, Rust, Python, JavaScript, TypeScript, Ruby, PHP, Swift, Lua, Bash and GDScript. Precise cross-file call graphs come from a language server when one is installed (clangd, rust-analyzer, gopls, pyright, tsserver...). Otherwise hacx falls back to name matching.

---

## How we measure

- **Cost** is in input-token equivalents, weighted the way usage is billed relative to fresh input: cache reads × 0.1, cache writes × 1.25, fresh input × 1, output × 5. This counts the re-reading that dominates agent costs, not just the code written.
- **Runs** are cold, with no memory from earlier runs. Each run gets a fresh copy of the project and the same task prompt, which differs only in the sentence naming the versioning tool to use.
- **Time** is the wall-clock time of the agent process, and **$** is the cost the agent harness reported for that run.

Results vary with the task and the model. Tasks that need more reading and touch more files gain more.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option. Unless you state otherwise, any contribution you submit for inclusion in hacx is dual licensed as above, without additional terms or conditions.
