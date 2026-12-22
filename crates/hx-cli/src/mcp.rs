//! `hx mcp`: the hx tool surface for agents over the Model Context Protocol
//! (JSON-RPC 2.0, newline-delimited, on stdio).
//!
//! Each tool runs this same `hx` binary with the matching arguments, so tool
//! output is exactly the compact CLI text (or JSON with `json: true`) and
//! there is one implementation of every command. Register with e.g.
//! `claude mcp add hacx -- hx mcp`.
//!
//! Identity: `HX_AGENT` from the environment if set, otherwise the MCP
//! client's name plus this server's pid — stable for one session, distinct
//! between parallel sessions, which is what leases need.
//!
//! Projects: by default the server works on the repository it is started in.
//! `--project DIR` (repeatable) serves several: each DIR is a repository, or
//! a folder whose subfolders are (hacx or git). With more than one, every tool
//! takes a `project` argument (the Claude Desktop extension uses this).
//!
//! The hub's remote connector reuses this tool surface one call at a time:
//! `hx mcp tools` prints the tool list, `hx mcp call NAME` runs one tool with
//! JSON arguments on stdin, and `hx mcp instructions` prints the guidance.

use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Result;
use serde_json::{Value, json};

const PROTOCOL: &str = "2025-06-18";
const SUPPORTED: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "hacx (hx) is a symbol-aware version control system. Prefer these tools over git for this repository. \
Targets are `path` or `path::Symbol` (e.g. `src/parse.rs::Parser::parse`). \
Before editing code another agent may touch, hx_claim it; hx_release when done. \
Leave hx_mark checkpoints at milestones (summary + next step) and start a session with hx_resume. \
For parallel work use a lane (hx_lane new) and pass its path as `workspace`; hx_lane sync early and often, hx_lane land when done. Merges (hx_merge, lane sync, hx_pick) work symbol by symbol; a conflict names the symbol and leaves diff3 markers to resolve. \
Branches named origin/* are teammates' work on the team hub and may update in the background; hx_status mentions new ones. Never pull, merge or push them unless the user asks.";

/// The coding workflow, in tool names. Each call re-reads the whole
/// context, so the point is few, big calls.
const WORKFLOW: &str = "\
For a coding task, use 4-5 calls in all. Each call re-reads your whole context, so fewer, bigger calls save tokens; don't explore file by file.
  1. hx_explore {terms: 6-10 words from the task}: the best-matching code with source and callers, the tests, docs, the project's RULES, MEMORY from earlier agents, and a PRECEDENT (the past change that did the same kind of thing). Follow the precedent: it shows every file such a change touches.
  2. hx_code {targets: [FILE::NAME, ...]}: every other definition you need, in one call (a bare FILE: whole if short, else its outline).
  3. hx_edit {script}: every edit and new file in one call, anchored by definition name; use it instead of your editor tools. It prints the changed lines, so no diff, status or Read is needed to check them. Nothing is written unless every edit applies.
  4. The project's own steps from RULES (shell), then hx_commit {message} (or, when nothing has to run in between, give hx_edit a `message` and it commits too: one call), then hx_remember {text, about: [FILE::NAME]} with what the next agent should know that the code doesn't say.";

/// Everything the server tells the agent up front: it lands in the cached
/// part of the prompt, the same for every agent on this repository state.
fn instructions(dir: Option<&Path>) -> String {
    let mut text = format!("{INSTRUCTIONS}\n\n{WORKFLOW}");
    let mut brief = Command::new(std::env::current_exe().unwrap_or_else(|_| "hx".into()));
    brief.arg("brief").stdin(std::process::Stdio::null());
    if let Some(d) = dir {
        brief.current_dir(d);
    }
    if let Ok(o) = brief.output()
        && o.status.success()
    {
        let brief = String::from_utf8_lossy(&o.stdout);
        let brief: String = brief.chars().take(8000).collect();
        if !brief.trim().is_empty() {
            text.push_str("\n\n");
            text.push_str(brief.trim_end());
        }
    }
    text
}

struct Tool {
    name: &'static str,
    description: &'static str,
    props: Value,
    required: &'static [&'static str],
    argv: fn(&Value) -> Vec<String>,
}

fn s(v: &Value, k: &str) -> Option<String> {
    match v.get(k)? {
        Value::String(x) if !x.is_empty() => Some(x.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn b(v: &Value, k: &str) -> bool {
    v.get(k).and_then(Value::as_bool).unwrap_or(false)
}

fn opt(out: &mut Vec<String>, flag: &str, val: Option<String>) {
    if let Some(x) = val {
        out.push(flag.into());
        out.push(x);
    }
}

fn flag(out: &mut Vec<String>, flag: &str, on: bool) {
    if on {
        out.push(flag.into());
    }
}

fn tools() -> Vec<Tool> {
    let str_ = |d: &str| json!({ "type": "string", "description": d });
    let bool_ = |d: &str| json!({ "type": "boolean", "description": d });
    let int_ = |d: &str| json!({ "type": "integer", "description": d });
    vec![
        Tool {
            name: "hx_explore",
            description: "Start every coding task here, in ONE call: the code that best matches the task (source and callers), the tests that cover it, docs, the project's rules for agents, memory from earlier agents and a precedent change that did the same kind of thing.",
            props: json!({ "terms": { "type": "array", "items": { "type": "string" }, "description": "6-10 words from the task (names, concepts)" }, "paths": { "type": "array", "items": { "type": "string" }, "description": "Only look under these paths" }, "budget": int_("Approximate token budget (default 7000)"), "detail": {"type": "string", "enum": ["auto", "compact", "full"], "default": "auto", "description": "Auto uses compact through 1500 tokens. Compact skips graph and precedent. Full runs all analysis within the same output budget."} }),
            required: &["terms"],
            argv: |a| {
                let mut v = vec!["explore".to_string()];
                for p in a.get("paths").and_then(Value::as_array).into_iter().flatten() {
                    opt(&mut v, "--in", p.as_str().map(str::to_string));
                }
                opt(&mut v, "--budget", s(a, "budget"));
                opt(&mut v, "--detail", s(a, "detail"));
                v.push("--".into());
                match a.get("terms") {
                    Some(Value::Array(ts)) => v.extend(ts.iter().filter_map(|t| t.as_str().map(str::to_string))),
                    _ => v.extend(s(a, "terms")),
                }
                v
            },
        },
        Tool {
            name: "hx_code",
            description: "Source of definitions, all in ONE call: FILE::NAME, FILE:LINE, FILE:START-END (inclusive), a bare NAME, or a FILE (whole if short, else its outline). A target that fails doesn't stop the others. Definitions already shown in this session and unchanged are named, not repeated (again: true prints them).",
            props: json!({ "targets": { "type": "array", "items": { "type": "string" }, "description": "FILE::NAME, FILE:LINE, FILE:START-END or NAME" }, "max_lines": int_("Lines per definition (default 400)"), "again": bool_("Print definitions already shown"), "stats": bool_("Append delivery counts, bytes and elapsed time") }),
            required: &["targets"],
            argv: |a| {
                let mut v = vec!["code".to_string()];
                opt(&mut v, "--max-lines", s(a, "max_lines"));
                flag(&mut v, "--again", b(a, "again"));
                flag(&mut v, "--stats", b(a, "stats"));
                v.push("--".into());
                match a.get("targets") {
                    Some(Value::Array(ts)) => v.extend(ts.iter().filter_map(|t| t.as_str().map(str::to_string))),
                    _ => v.extend(s(a, "targets")),
                }
                v
            },
        },
        Tool {
            name: "hx_edit",
            description: "Every edit and new file in ONE call, all or nothing, anchored by definition name (no Read needed). Script ops: `@@ create FILE` (whole file follows); `@@ insert-after FILE::NAME`, `insert-before`, `replace`, `delete`, `@@ append FILE` (lines follow); `@@ change FILE::NAME` (or `@@ change FILE`) followed by blocks `<<<` old lines `===` new lines `>>>`, where the old text (whole lines, or part of a line as in an editor's replace) must occur once in that definition; indentation may differ. Prints the changed lines; on failure names the op to fix and shows the closest text to copy, and nothing is written. With `message`, the edits are committed too, in the same call.",
            props: json!({ "script": str_("The edit script"), "message": str_("Commit the edits with this message (same call)") }),
            required: &["script"],
            argv: |a| {
                let mut v = vec!["edit".to_string()];
                opt(&mut v, "-m", s(a, "message"));
                v
            },
        },
        Tool {
            name: "hx_grep",
            description: "Search the working copy; hits are grouped by the definition they are in.",
            props: json!({ "pattern": str_("Regex (or literal with fixed)"), "paths": { "type": "array", "items": { "type": "string" }, "description": "Files or folders" }, "ignore_case": bool_("Any case"), "word": bool_("Whole words"), "fixed": bool_("Literal text") }),
            required: &["pattern"],
            argv: |a| {
                let mut v = vec!["grep".to_string()];
                flag(&mut v, "-i", b(a, "ignore_case"));
                flag(&mut v, "-w", b(a, "word"));
                flag(&mut v, "-F", b(a, "fixed"));
                v.push("--".into());
                v.push(s(a, "pattern").unwrap_or_default());
                v.extend(a.get("paths").and_then(Value::as_array).into_iter().flatten().filter_map(|p| p.as_str().map(str::to_string)));
                v
            },
        },
        Tool {
            name: "hx_precedent",
            description: "The past change that last extended FILE::NAME, trimmed to the parts related to it: a recipe for doing the same kind of change again.",
            props: json!({ "targets": { "type": "array", "items": { "type": "string" }, "description": "FILE::NAME" } }),
            required: &["targets"],
            argv: |a| {
                let mut v = vec!["precedent".to_string(), "--".into()];
                v.extend(a.get("targets").and_then(Value::as_array).into_iter().flatten().filter_map(|p| p.as_str().map(str::to_string)));
                v
            },
        },
        Tool {
            name: "hx_remember",
            description: "Leave the next agent a fact the code doesn't say (where things live, conventions, pitfalls), anchored to the code it is about: hx_explore shows it to later agents, marked when that code changes.",
            props: json!({ "text": str_("The fact, a sentence or two"), "about": { "type": "array", "items": { "type": "string" }, "description": "FILE::NAME or FILE it is about" } }),
            required: &["text"],
            argv: |a| {
                let mut v = vec!["remember".to_string()];
                for x in a.get("about").and_then(Value::as_array).into_iter().flatten() {
                    opt(&mut v, "--about", x.as_str().map(str::to_string));
                }
                v.push("--".into());
                v.push(s(a, "text").unwrap_or_default());
                v
            },
        },
        Tool {
            name: "hx_memory",
            description: "Everything earlier agents left in project memory (facts and task trails), or forget one fact by id.",
            props: json!({ "forget": str_("Fact id to forget") }),
            required: &[],
            argv: |a| {
                let mut v = vec!["memory".to_string()];
                opt(&mut v, "--forget", s(a, "forget"));
                v
            },
        },
        Tool {
            name: "hx_status",
            description: "Changed files and the symbols changed in them (vs the last change), plus leases others hold on them.",
            props: json!({}),
            required: &[],
            argv: |_| vec!["status".into()],
        },
        Tool {
            name: "hx_diff",
            description: "Diff. No revs: last change → working copy; one rev: rev → working copy; two: rev → rev. Scope to one symbol with `symbol`.",
            props: json!({ "revs": { "type": "array", "items": { "type": "string" }, "description": "0-2 revisions (@, @~1, branch, id prefix, change id prefix)" }, "symbol": str_("Only this symbol (qualified or bare name)"), "stat": bool_("Summary only") }),
            required: &[],
            argv: |a| {
                let mut v = vec!["diff".to_string()];
                if let Some(rs) = a.get("revs").and_then(Value::as_array) {
                    v.extend(rs.iter().filter_map(|r| r.as_str().map(str::to_string)));
                }
                opt(&mut v, "--symbol", s(a, "symbol"));
                flag(&mut v, "--stat", b(a, "stat"));
                v
            },
        },
        Tool {
            name: "hx_log",
            description: "History, newest first, with intents. `symbol` keeps only changes that touched it.",
            props: json!({ "rev": str_("Start revision (default @)"), "limit": int_("Max entries (default 20)"), "symbol": str_("Only changes touching this symbol"), "symbols": bool_("List changed symbols per change") }),
            required: &[],
            argv: |a| {
                let mut v = vec!["log".to_string(), s(a, "rev").unwrap_or_else(|| "@".into())];
                opt(&mut v, "-n", Some(s(a, "limit").unwrap_or_else(|| "20".into())));
                opt(&mut v, "--symbol", s(a, "symbol"));
                flag(&mut v, "--symbols", b(a, "symbols"));
                v
            },
        },
        Tool {
            name: "hx_show",
            description: "One change: metadata, intent, changed symbols and diff.",
            props: json!({ "rev": str_("Revision (default @)"), "stat": bool_("Summary only") }),
            required: &[],
            argv: |a| {
                let mut v = vec!["show".to_string(), s(a, "rev").unwrap_or_else(|| "@".into())];
                flag(&mut v, "--stat", b(a, "stat"));
                v
            },
        },
        Tool {
            name: "hx_origin",
            description: "Which change last touched a line: `path:line` or `path:start-end`. Shows author, intent, the agent's mark and the enclosing symbol.",
            props: json!({ "target": str_("path:line or path:start-end"), "rev": str_("Start from this revision instead of the working copy") }),
            required: &["target"],
            argv: |a| {
                let mut v = vec!["origin".to_string(), s(a, "target").unwrap_or_default()];
                opt(&mut v, "--rev", s(a, "rev"));
                v
            },
        },
        Tool {
            name: "hx_why",
            description: "Every change that touched a symbol, with intents — who changed this function and why.",
            props: json!({ "symbol": str_("Qualified or bare symbol name"), "file": str_("Only look in this file (faster)"), "limit": int_("Max events") }),
            required: &["symbol"],
            argv: |a| {
                let mut v = vec!["why".to_string(), s(a, "symbol").unwrap_or_default()];
                opt(&mut v, "--file", s(a, "file"));
                opt(&mut v, "-n", s(a, "limit"));
                v
            },
        },
        Tool {
            name: "hx_symbols",
            description: "Symbols defined in a file with line ranges and visibility (pub/mod/priv), plus its imports.",
            props: json!({ "file": str_("File path"), "rev": str_("Read from this revision") }),
            required: &["file"],
            argv: |a| {
                let mut v = vec!["symbols".to_string(), s(a, "file").unwrap_or_default()];
                opt(&mut v, "--rev", s(a, "rev"));
                v
            },
        },
        Tool {
            name: "hx_commit",
            description: "Record the working copy as a change. Give the intent (why), not just the what. Also finishes a merge once conflicts are resolved.",
            props: json!({ "message": str_("Commit message (optional when finishing a merge)"), "intent": str_("Why this change exists"), "amend": bool_("Replace the last change, keeping its change id") }),
            required: &[],
            argv: |a| {
                let mut v = vec!["commit".to_string()];
                opt(&mut v, "-m", s(a, "message"));
                opt(&mut v, "--intent", s(a, "intent"));
                flag(&mut v, "--amend", b(a, "amend"));
                v
            },
        },
        Tool {
            name: "hx_claim",
            description: "Lease `path` or `path::Symbol` so other agents are warned before touching it. Renews if you already hold it.",
            props: json!({ "target": str_("path or path::Symbol"), "ttl": str_("Duration: 90s, 30m (default), 2h"), "note": str_("What you are doing"), "force": bool_("Break overlapping leases of others") }),
            required: &["target"],
            argv: |a| {
                let mut v = vec!["claim".to_string(), s(a, "target").unwrap_or_default()];
                opt(&mut v, "--ttl", s(a, "ttl"));
                opt(&mut v, "--note", s(a, "note"));
                flag(&mut v, "--force", b(a, "force"));
                v
            },
        },
        Tool {
            name: "hx_release",
            description: "Release a lease, or all of yours with `all`.",
            props: json!({ "target": str_("path or path::Symbol"), "all": bool_("Release every lease you hold") }),
            required: &[],
            argv: |a| {
                let mut v = vec!["release".to_string()];
                v.extend(s(a, "target"));
                flag(&mut v, "--all", b(a, "all"));
                v
            },
        },
        Tool {
            name: "hx_who",
            description: "Who holds which leases, and each lane's agent, progress and last mark.",
            props: json!({}),
            required: &[],
            argv: |_| vec!["who".into()],
        },
        Tool {
            name: "hx_mark",
            description: "Save a context checkpoint: what is done (summary), what is next, open questions. Files and symbols in flight are captured automatically.",
            props: json!({ "summary": str_("What is done / current state"), "next": str_("The next step"), "questions": { "type": "array", "items": { "type": "string" }, "description": "Open questions" } }),
            required: &["summary"],
            argv: |a| {
                let mut v = vec!["mark".to_string(), s(a, "summary").unwrap_or_default()];
                opt(&mut v, "--next", s(a, "next"));
                for q in a.get("questions").and_then(Value::as_array).into_iter().flatten() {
                    opt(&mut v, "-q", q.as_str().map(str::to_string));
                }
                v
            },
        },
        Tool {
            name: "hx_resume",
            description: "Compact context to continue work: your latest marks (next step, questions), what is in flight, your leases, contested code, lane state.",
            props: json!({ "limit": int_("Marks to show (default 3)"), "agent": str_("Resume another agent's work") }),
            required: &[],
            argv: |a| {
                let mut v = vec!["resume".to_string()];
                opt(&mut v, "-n", s(a, "limit"));
                opt(&mut v, "--agent", s(a, "agent"));
                v
            },
        },
        Tool {
            name: "hx_lane",
            description: "Lanes: your own workspace following a shared branch. new → returns the path to pass as `workspace`; sync → pull in the branch (reports symbol overlaps early); land → put your changes on the branch; list; rm.",
            props: json!({ "action": { "type": "string", "enum": ["new", "list", "sync", "land", "rm"] }, "name": str_("Lane name (default: the workspace's lane)"), "onto": str_("For new: branch to follow (default current)") }),
            required: &["action"],
            argv: |a| {
                let action = s(a, "action").unwrap_or_else(|| "list".into());
                let mut v = vec!["lane".to_string(), action.clone()];
                v.extend(s(a, "name"));
                if action == "new" {
                    opt(&mut v, "--onto", s(a, "onto"));
                }
                v
            },
        },
        Tool {
            name: "hx_merge",
            description: "Merge a branch or change into the current one. Merges symbol by symbol: edits to different functions of a file never conflict. A clean merge is committed; conflicts are named by symbol with diff3 markers in the file — fix them, then hx_commit. `abort` undoes an unfinished merge.",
            props: json!({ "rev": str_("Branch or change to merge"), "message": str_("Merge message"), "no_commit": bool_("Leave a clean merge uncommitted"), "abort": bool_("Abandon the unfinished merge") }),
            required: &[],
            argv: |a| {
                let mut v = vec!["merge".to_string()];
                if b(a, "abort") {
                    v.push("--abort".into());
                    return v;
                }
                v.extend(s(a, "rev"));
                opt(&mut v, "-m", s(a, "message"));
                flag(&mut v, "--no-commit", b(a, "no_commit"));
                v
            },
        },
        Tool {
            name: "hx_patch",
            description: "hxpatch: a change as symbol-anchored edits that still apply after unrelated edits elsewhere. create writes `file` from `rev`; apply applies `file` to the working copy (check: dry run; commit: record it with the patch's message and intent).",
            props: json!({ "action": { "type": "string", "enum": ["create", "apply"] }, "rev": str_("For create: the change (default @)"), "file": str_("Patch file path"), "check": bool_("Dry run"), "commit": bool_("Commit after a clean apply"), "strict": bool_("For apply: refuse if the working copy lacks a symbol the patch calls"), "verified_on": str_("For create: comma-separated build profiles it was verified on") }),
            required: &["action", "file"],
            argv: |a| {
                let action = s(a, "action").unwrap_or_else(|| "create".into());
                let mut v = vec!["patch".to_string(), action.clone()];
                if action == "create" {
                    v.push(s(a, "rev").unwrap_or_else(|| "@".into()));
                    opt(&mut v, "-o", s(a, "file"));
                    if let Some(p) = s(a, "verified_on") {
                        v.push("--verified-on".into());
                        v.push(p);
                    }
                } else {
                    v.extend(s(a, "file"));
                    flag(&mut v, "--check", b(a, "check"));
                    flag(&mut v, "--commit", b(a, "commit"));
                    flag(&mut v, "--strict", b(a, "strict"));
                }
                v
            },
        },
        Tool {
            name: "hx_pick",
            description: "Apply one change from another branch or lane onto the working copy (symbol-anchored) and commit it with its message and intent.",
            props: json!({ "rev": str_("Change to pick"), "no_commit": bool_("Apply only") }),
            required: &["rev"],
            argv: |a| {
                let mut v = vec!["pick".to_string(), s(a, "rev").unwrap_or_default()];
                flag(&mut v, "--no-commit", b(a, "no_commit"));
                v
            },
        },
        Tool {
            name: "hx_heat",
            description: "Churn heatmap: files (and their symbols) changed most often and most recently. Use it to find fragile or contended code before editing.",
            props: json!({ "limit": int_("Last N changes"), "since": str_("Only newer than, e.g. 30d"), "path": str_("Path prefix"), "top": int_("Rows (default 20)") }),
            required: &[],
            argv: |a| {
                let mut v = vec!["heat".to_string()];
                opt(&mut v, "-n", s(a, "limit"));
                opt(&mut v, "--since", s(a, "since"));
                opt(&mut v, "--path", s(a, "path"));
                opt(&mut v, "--top", s(a, "top"));
                v
            },
        },
        Tool {
            name: "hx_cond",
            description: "Build profiles and conditional compilation: which #if/#ifdef (C, C++, C#) and #[cfg] (Rust) regions a build profile compiles out. Without `file`: per-file summary; `macros`: the macro/cfg names guarding code and their state; `list_profiles`: the profiles.",
            props: json!({ "file": str_("A file"), "profile": str_("Profile (default: first)"), "macros": bool_("Macro usage table"), "list_profiles": bool_("List profiles only") }),
            required: &[],
            argv: |a| {
                if b(a, "list_profiles") {
                    return vec!["builds".into()];
                }
                let mut v = vec!["cond".to_string()];
                v.extend(s(a, "file"));
                opt(&mut v, "-p", s(a, "profile"));
                flag(&mut v, "--macros", b(a, "macros"));
                v
            },
        },
        Tool {
            name: "hx_tag",
            description: "Tags with patch stacks. new: tag `at` (default @) with the stack since the nearest tagged ancestor; list; show: a tag's patches (picked-from, verified-on); diff: patches in tag/rev `name` but not `other` and vice versa, matched across picks.",
            props: json!({ "action": { "type": "string", "enum": ["new", "list", "show", "diff"] }, "name": str_("Tag (or rev for diff)"), "other": str_("For diff: the other tag or rev"), "at": str_("For new: rev (default @)"), "message": str_("For new"), "profile": str_("For new: build profile it ships with") }),
            required: &["action"],
            argv: |a| {
                let action = s(a, "action").unwrap_or_else(|| "list".into());
                let mut v = vec!["tag".to_string(), action.clone()];
                match action.as_str() {
                    "list" => {}
                    "diff" => {
                        v.extend(s(a, "name"));
                        v.extend(s(a, "other"));
                    }
                    _ => {
                        v.extend(s(a, "name"));
                        if action == "new" {
                            opt(&mut v, "--at", s(a, "at"));
                            opt(&mut v, "-m", s(a, "message"));
                            opt(&mut v, "-p", s(a, "profile"));
                        }
                    }
                }
                v
            },
        },
        Tool {
            name: "hx_calls",
            description: "Callers and callees of a symbol. Exact when a language server is installed (rust-analyzer, clangd, gopls, pyright, typescript-language-server; the first call may wait for it to index), otherwise matched by name (marked `name match`). Use before changing a signature.",
            props: json!({ "target": str_("path::Symbol"), "names": bool_("Name matching only (fast, approximate)"), "timeout": int_("Seconds to wait for the language server (default 120)") }),
            required: &["target"],
            argv: |a| {
                let mut v = vec!["calls".to_string(), s(a, "target").unwrap_or_default()];
                flag(&mut v, "--names", b(a, "names"));
                opt(&mut v, "--timeout", s(a, "timeout"));
                v
            },
        },
        Tool {
            name: "hx_watch",
            description: "Wait for live edits in the working copy (needs the hxd daemon): which files and symbols changed, who most likely made each edit, and lease violations. Returns the next batch (or nothing after `wait` seconds) and a `seq` to pass as `since` next time so nothing is missed.",
            props: json!({ "since": int_("Sequence number from the previous call (default: from now)"), "path": str_("Only this file or directory"), "symbol": str_("Only edits to this symbol (`Sym` or `path::Sym`)"), "wait": int_("Seconds to wait (default 25)") }),
            required: &[],
            argv: |a| {
                let mut v = vec!["watch".to_string(), "--once".to_string()];
                opt(&mut v, "--since", s(a, "since"));
                opt(&mut v, "--path", s(a, "path"));
                opt(&mut v, "--symbol", s(a, "symbol"));
                opt(&mut v, "--wait", s(a, "wait"));
                v
            },
        },
        Tool {
            name: "hx_switch",
            description: "Switch the working copy to a branch, keeping unrelated uncommitted edits.",
            props: json!({ "branch": str_("Branch"), "create": bool_("Create it at the current change") }),
            required: &["branch"],
            argv: |a| {
                let mut v = vec!["switch".to_string(), s(a, "branch").unwrap_or_default()];
                flag(&mut v, "--create", b(a, "create"));
                v
            },
        },
    ]
}

/// A repository the server works on.
struct Project {
    name: String,
    path: PathBuf,
}

fn is_repo(p: &Path) -> bool {
    p.join(".hacx").is_dir() || p.join(".git").exists()
}

/// Each directory is a repository, or a folder of repositories (one level).
fn find_projects(dirs: &[PathBuf]) -> Vec<Project> {
    let mut paths = Vec::new();
    for d in dirs {
        let d = std::path::absolute(d).unwrap_or_else(|_| d.clone());
        if is_repo(&d) {
            paths.push(d);
        } else if let Ok(rd) = std::fs::read_dir(&d) {
            let mut subs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir() && is_repo(p)).collect();
            subs.sort();
            paths.extend(subs);
        }
    }
    paths.dedup();
    let mut out: Vec<Project> = Vec::new();
    for p in paths {
        let base = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string());
        let mut name = base.clone();
        let mut i = 2;
        while out.iter().any(|o| o.name == name) {
            name = format!("{base}-{i}");
            i += 1;
        }
        out.push(Project { name, path: p });
    }
    out
}

fn tool_json(t: &Tool, projects: &[Project]) -> Value {
    let mut props = t.props.as_object().cloned().unwrap_or_default();
    let mut required: Vec<&str> = t.required.to_vec();
    if projects.len() > 1 {
        let names: Vec<&str> = projects.iter().map(|p| p.name.as_str()).collect();
        props.insert("project".into(), json!({ "type": "string", "enum": names, "description": "Which project (see hx_projects)" }));
        required.push("project");
    }
    props.insert("workspace".into(), json!({ "type": "string", "description": "Directory to run in (a lane's path); default: the project's directory" }));
    props.insert("json".into(), json!({ "type": "boolean", "description": "Structured JSON output instead of compact text" }));
    json!({ "name": t.name, "description": t.description, "inputSchema": { "type": "object", "properties": props, "required": required } })
}

const PROJECTS_TOOL: &str = "hx_projects";

fn projects_tool() -> Value {
    json!({
        "name": PROJECTS_TOOL,
        "description": "The projects this server works on: name and folder. Pass the name as `project` to every other tool.",
        "inputSchema": { "type": "object", "properties": {} }
    })
}

/// The directory a tool call runs in: its `workspace`, else its project.
fn call_dir(args: &Value, projects: &[Project]) -> Result<Option<PathBuf>, String> {
    if let Some(ws) = s(args, "workspace") {
        return Ok(Some(PathBuf::from(ws)));
    }
    match (projects.len(), s(args, "project")) {
        (0, _) => Ok(None),
        (1, _) => Ok(Some(projects[0].path.clone())),
        (_, Some(name)) => projects
            .iter()
            .find(|p| p.name == name || p.path == Path::new(&name))
            .map(|p| Some(p.path.clone()))
            .ok_or_else(|| format!("unknown project {name:?}; see hx_projects")),
        (_, None) => Err("several projects are open: pass `project` (see hx_projects)".into()),
    }
}

fn call(t: &Tool, args: &Value, agent: &str, dir: Option<&Path>) -> (String, bool) {
    let mut argv = (t.argv)(args);
    if b(args, "json") {
        argv.push("--json".into());
    }
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => return (format!("cannot locate hx: {e}"), true),
    };
    let mut cmd = Command::new(exe);
    // HX_SESSION: what this session was shown (hx code names repeats).
    cmd.args(&argv).env("HX_AGENT", agent).env("HX_SESSION", agent);
    if let Some(d) = dir {
        cmd.current_dir(d);
    }
    let script = if t.name == "hx_edit" { s(args, "script") } else { None };
    cmd.stdin(if script.is_some() { std::process::Stdio::piped() } else { std::process::Stdio::null() });
    cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let run = cmd.spawn().and_then(|mut child| {
        if let (Some(text), Some(mut stdin)) = (script, child.stdin.take()) {
            stdin.write_all(text.as_bytes())?;
        }
        child.wait_with_output()
    });
    match run {
        Ok(o) => {
            let mut text = String::from_utf8_lossy(&o.stdout).into_owned();
            let err = String::from_utf8_lossy(&o.stderr);
            if !err.trim().is_empty() {
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                text.push_str(err.trim_end());
            }
            if text.trim().is_empty() {
                text = "ok".into();
            }
            (text, !o.status.success())
        }
        Err(e) => (format!("running hx: {e}"), true),
    }
}

fn reply(out: &mut impl Write, id: &Value, result: Result<Value, (i64, String)>) -> std::io::Result<()> {
    let msg = match result {
        Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        Err((code, m)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": m } }),
    };
    writeln!(out, "{msg}")?;
    out.flush()
}

/// One-shot modes for the hub's remote connector (see the module doc).
pub enum Once {
    Tools,
    Call(String),
    Instructions,
}

pub fn once(mode: Once) -> Result<()> {
    let tools = tools();
    match mode {
        Once::Tools => println!("{}", json!(tools.iter().map(|t| tool_json(t, &[])).collect::<Vec<_>>())),
        Once::Instructions => println!("{}", instructions(None)),
        Once::Call(name) => {
            let mut input = String::new();
            std::io::stdin().read_to_string(&mut input)?;
            let args: Value = if input.trim().is_empty() { json!({}) } else { serde_json::from_str(&input)? };
            let agent = std::env::var("HX_AGENT").unwrap_or_else(|_| format!("agent#{}", std::process::id()));
            let (text, is_error) = match tools.iter().find(|t| t.name == name) {
                Some(t) => call(t, &args, &agent, None),
                None => (format!("unknown tool {name}"), true),
            };
            println!("{}", json!({ "text": text, "isError": is_error }));
        }
    }
    Ok(())
}

pub fn serve(dirs: &[PathBuf]) -> Result<()> {
    let tools = tools();
    let projects = find_projects(dirs);
    if !dirs.is_empty() && projects.is_empty() {
        anyhow::bail!("no repositories in {} (a project folder has .hacx or .git)", dirs.iter().map(|d| d.display().to_string()).collect::<Vec<_>>().join(", "));
    }
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    let mut agent = std::env::var("HX_AGENT").ok().filter(|a| !a.trim().is_empty());
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(&line) {
            Ok(m) => m,
            Err(e) => {
                reply(&mut out, &Value::Null, Err((-32700, format!("parse error: {e}"))))?;
                continue;
            }
        };
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let Some(id) = msg.get("id").cloned() else { continue }; // notifications need no answer
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        let result = match method {
            "initialize" => {
                let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL);
                let version = if SUPPORTED.contains(&asked) { asked } else { PROTOCOL };
                if agent.is_none() {
                    let client = params.pointer("/clientInfo/name").and_then(Value::as_str).unwrap_or("agent");
                    agent = Some(format!("{client}#{}", std::process::id()));
                }
                let text = match projects.len() {
                    0 => instructions(None),
                    1 => instructions(Some(&projects[0].path)),
                    _ => format!(
                        "{INSTRUCTIONS}\n\n{WORKFLOW}\n\nProjects (pass one as `project` to every tool): {}.",
                        projects.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ")
                    ),
                };
                Ok(json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": { "name": "hacx", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": text,
                }))
            }
            "ping" => Ok(json!({})),
            "tools/list" => {
                let mut list: Vec<Value> = tools.iter().map(|t| tool_json(t, &projects)).collect();
                if projects.len() > 1 {
                    list.insert(0, projects_tool());
                }
                Ok(json!({ "tools": list }))
            }
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
                if name == PROJECTS_TOOL {
                    let text = projects.iter().map(|p| format!("{}  {}", p.name, p.path.display())).collect::<Vec<_>>().join("\n");
                    Ok(json!({ "content": [{ "type": "text", "text": if text.is_empty() { "the server's own directory".into() } else { text } }], "isError": false }))
                } else {
                    match (tools.iter().find(|t| t.name == name), call_dir(&args, &projects)) {
                        (Some(t), Ok(dir)) => {
                            let who = agent.clone().unwrap_or_else(|| format!("agent#{}", std::process::id()));
                            let (text, is_error) = call(t, &args, &who, dir.as_deref());
                            Ok(json!({ "content": [{ "type": "text", "text": text }], "isError": is_error }))
                        }
                        (Some(_), Err(e)) => Ok(json!({ "content": [{ "type": "text", "text": e }], "isError": true })),
                        (None, _) => Err((-32602, format!("unknown tool {name}"))),
                    }
                }
            }
            _ => Err((-32601, format!("method not found: {method}"))),
        };
        reply(&mut out, &id, result)?;
    }
    Ok(())
}
