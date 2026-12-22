//! `hx` — the hacx command line.
//!
//! Every command supports `--json` (stable, machine-readable) for agents;
//! default output is compact text meant to be cheap in tokens.

mod agent;
mod checkpoint;
mod human;
mod mcp;
mod online;
mod ops;
mod update;

use std::io::{Read, Write};
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use hx_core::change::Change;
use hx_core::{Eol, ObjectKind, Repo, rev};
use serde_json::json;

use hx_engine::Side;

const AGENT_WORKFLOW: &str = "\
AGENTS: do a coding task in 4-5 calls. Each tool call re-reads your whole context, so
fewer, bigger calls are what saves tokens: don't explore with grep/sed/cat/head.
  1. hx explore <6-10 words from the task>
       ONE answer: the best-matching code with source and callers, the tests that cover
       it, the docs, the project's RULES for agents (how to add strings, tests...) and a
       PRECEDENT: the past change that did the same kind of thing, trimmed to its parts.
       Follow the precedent; it shows every file such a change has to touch.
  2. hx code <FILE::NAME> <FILE::NAME> ...   everything else you need, in ONE call
       (also FILE:LINE, a bare NAME, or a FILE: whole if short, else its outline).
       hx precedent FILE::NAME for another recipe.
  3. hx edit <<'EOF' ... EOF   ALL edits AND new files in ONE call (format below).
       Use it instead of your editor/Write tools: 10 edits there are 10 calls (plus a
       Read before each); here they are one, anchored by definition name, so no Read
       is needed. Nothing is written unless every edit applies: fix the one named
       in the error and resend the same script.
  4. the project's own steps from RULES (e.g. a string extractor), then
       hx commit -m \"msg\"   (hx edit already printed every changed line: no diff,
       status or Read needed to check it). When nothing has to run between the edit
       and the commit, end the edit script with `@@ commit` and the message lines:
       edit and commit in ONE call.
  5. In the same call as the commit, leave the next agent what you learned that the
     code doesn't say (where things live, conventions, pitfalls), anchored to code:
       hx remember \"Draft notes live in notes.json under 'x'; forget clears them\" \\
         --about FILE::NAME --about FILE::NAME
     hx explore shows it to the next agent (MEMORY), marked when that code changes.
";

/// The agent workflow in brief, for `hx brief --write` and the MCP server.
pub(crate) const BRIEF_WORKFLOW: &str = "\
VERSION CONTROL: this repository uses hacx (hx). For a coding task, fewer and bigger calls save tokens:
  1. hx explore <6-10 words from the task>: code, tests, rules, memory and a precedent change in one answer
  2. hx code FILE::NAME FILE::NAME ...: every other definition you need, in one call
  3. hx edit: every edit and new file in one call, anchored by definition name (format: hx edit --help);
     it prints the changed lines, so no diff, status or Read is needed to check them
  4. the project's own steps, then hx commit -m \"msg\" and, in the same call,
     hx remember \"what the next agent should know\" --about FILE::NAME";

/// `hx edit --help`: the script format with an example, so an agent that
/// cut the main help short can still find it in one call.
const EDIT_FORMAT: &str = "\
Script format (stdin, or -f FILE). Ops start with `@@`; all apply or none:
  @@ create FILE                   the whole new file follows
  @@ append FILE                   lines to add at the end of FILE
  @@ insert-after FILE::NAME       lines to add after that definition
  @@ insert-before FILE::NAME      lines to add before it
  @@ replace FILE::NAME            the whole new definition follows
  @@ delete FILE::NAME             remove that definition
  @@ change FILE::NAME             one or more blocks:  <<<  old text  ===  new text  >>>
  @@ change FILE                   the same, anywhere in the file
  @@ commit                        last: the lines after it are the commit message
                                   (edits and commit in one call; or hx edit -m MSG)
Scripts may be UTF-8 (with or without BOM) or UTF-16, so on Windows PowerShell
`$script | Out-File e.txt; hx edit -f e.txt` works as well as a bash heredoc.
The old text of a change must occur once in that definition (or file): whole lines or
part of one, like an editor's replace; indentation may differ. On a miss the error names
the op and shows the closest text to copy; nothing is written. On success hx edit prints
every changed line, so no diff, status or Read is needed to check it.

Example:
  hx edit <<'EOF'
  @@ change src/notes.gd::add
  <<<
  \tlist.append(row)
  ===
  \tlist.append(row)
  \tlist = list.slice(-20)
  >>>
  @@ insert-after src/notes.gd::add

  static func clear(list: Array) -> void:
  \tlist.clear()
  @@ create tests/test_clear.gd
  extends SceneTree
  EOF";

const AGENT_GUIDE: &str = "\
Reading code:
  hx explore <words...>       code map + tests + docs + rules + precedent for a task
  hx precedent <file>::<name> the past change that last extended that code, trimmed
  hx code <t1> <t2> ...       definitions' source: <file>::<name>, <file>:<line> or <name>
  hx grep <regex> [path...]   hits grouped by the function/class they are in (-w, -i, -F)
  hx symbols <file> [-g text] outline: every definition with its line range
Changing code:
  hx edit <<'EOF'             every edit in one call, anchored to definitions; ops:
  @@ create <file>                   the whole new file follows
  @@ insert-after <file>::<name>     lines to add after that definition (also
  <new lines>                        insert-before, replace, delete, append <file>)
  @@ change <file>::<name>           blocks: old text (must occur once inside that
  <<<                                definition, or the file with `@@ change <file>`;
                                     whole lines or part of one, like an editor's
                                     replace; indentation may differ) → new text
  <old lines>
  ===
  <new lines>
  >>>
  EOF
  hx status                   changed files and the symbols changed in each
  hx diff [path...]           diff vs the last change (--stat for a summary, -s <symbol>)
  hx commit -m \"msg\"          record every change in the working copy (no staging step)
  hx log -n 5                 recent changes
In a git repository hx follows git by itself: no import step.";

#[derive(Parser)]
#[command(name = "hx", version, about = "hacx: version control for humans and agents", before_help = AGENT_WORKFLOW, after_help = format!("{AGENT_GUIDE}

hx edit SCRIPT FORMAT (also: hx edit --help)
{EDIT_FORMAT}"))]
struct Cli {
    /// Machine-readable JSON output.
    #[arg(long, global = true)]
    json: bool,
    /// Act as this agent (leases, marks). Default: $HX_AGENT, the lane's
    /// agent, then the author.
    #[arg(long = "as", global = true, value_name = "AGENT")]
    agent: Option<String>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Create a new hacx repository.
    Init {
        #[arg(default_value = ".")]
        path: PathBuf,
    },
    /// Show changed files and the symbols changed in them.
    Status {
        /// Files only, skip symbol analysis.
        #[arg(long)]
        no_symbols: bool,
    },
    /// Show differences. No revs: last change → working copy.
    /// One rev: rev → working copy. Two revs: rev → rev.
    Diff {
        /// Revisions (at most two), then paths to limit the diff to.
        revs: Vec<String>,
        /// Only show changes inside this symbol (qualified or bare name).
        #[arg(long, short)]
        symbol: Option<String>,
        /// Summary only: files, line counts, symbols.
        #[arg(long)]
        stat: bool,
        /// Lines of context.
        #[arg(long, short = 'U', default_value_t = 3)]
        context: usize,
    },
    /// Record the working copy as a new change.
    Commit {
        /// Required, except when finishing a merge (its message is used).
        #[arg(long, short)]
        message: Option<String>,
        /// Why this change exists (kept separate from the message).
        #[arg(long, short)]
        intent: Option<String>,
        /// Author, e.g. "Ada <ada@x.org>" or "agent:claude".
        #[arg(long)]
        author: Option<String>,
        /// Replace the last change, keeping its change id.
        #[arg(long)]
        amend: bool,
        /// Build profiles this change was verified on (adds a Verified-On trailer).
        #[arg(long, value_delimiter = ',')]
        verified_on: Vec<String>,
    },
    /// List history.
    Log {
        #[arg(default_value = "@")]
        rev: String,
        #[arg(long, short = 'n')]
        limit: Option<usize>,
        /// Include changed symbols for each change.
        #[arg(long)]
        symbols: bool,
        /// Only changes that touched this symbol.
        #[arg(long, short)]
        symbol: Option<String>,
    },
    /// Show one change: metadata, symbols and diff.
    Show {
        #[arg(default_value = "@")]
        rev: String,
        #[arg(long)]
        stat: bool,
    },
    /// Which change last touched a line (or every line) of a file.
    Origin {
        /// `path` or `path:line` or `path:start-end`.
        target: String,
        /// Start from this revision instead of the working copy.
        #[arg(long, short)]
        rev: Option<String>,
    },
    /// Every change that touched a symbol, with intents.
    Why {
        /// Qualified (`Parser::parse`) or bare (`parse`) symbol name.
        symbol: String,
        /// Only look in this file (much faster on long histories).
        #[arg(long, short)]
        file: Option<String>,
        #[arg(long, short = 'n')]
        limit: Option<usize>,
    },
    /// Inspect or stop the running daemon (start it with `hxd`).
    Daemon {
        #[arg(value_parser = ["status", "stop"], default_value = "status")]
        action: String,
    },
    /// List the symbols defined in a file (an outline with line ranges).
    Symbols {
        file: String,
        /// Read the file from this revision instead of the working copy.
        #[arg(long, short)]
        rev: Option<String>,
        /// Only symbols whose qualified name contains this text (any case).
        #[arg(long, short)]
        grep: Option<String>,
        /// Only these kinds (function, method, class, variable, constant, …).
        #[arg(long, short, value_delimiter = ',')]
        kind: Vec<String>,
    },
    /// Search the working copy; hits are grouped by the definition they are in.
    Grep {
        /// Regular expression (or literal text with -F).
        pattern: String,
        /// Files or folders to search (default: everything).
        paths: Vec<String>,
        #[arg(short = 'i', long)]
        ignore_case: bool,
        /// Whole words only.
        #[arg(short = 'w', long)]
        word: bool,
        /// Literal text, not a regex.
        #[arg(short = 'F', long)]
        fixed: bool,
        /// Hits shown at most.
        #[arg(long, default_value_t = 80)]
        max: usize,
        /// Hits shown at most per file.
        #[arg(long, default_value_t = 25)]
        per_file: usize,
        /// Accepted for grep habits; line numbers, recursion, extended
        /// regexes and file names are always on.
        #[arg(short = 'n', hide = true, action = clap::ArgAction::Count)]
        _n: u8,
        #[arg(short = 'r', hide = true, action = clap::ArgAction::Count)]
        _rr: u8,
        #[arg(short = 'E', hide = true, action = clap::ArgAction::Count)]
        _e: u8,
        #[arg(short = 'H', hide = true, action = clap::ArgAction::Count)]
        _h: u8,
        #[arg(short = 'R', hide = true, action = clap::ArgAction::Count)]
        _r: u8,
    },
    /// Map the code for a task: best-matching definitions with source,
    /// callers, related tests and docs.
    Explore {
        /// Words describing the task (names, concepts).
        #[arg(required = true)]
        terms: Vec<String>,
        /// Only look under these paths (repeatable).
        #[arg(long = "in", value_name = "PATH")]
        paths: Vec<String>,
        /// Analysis depth. Auto uses compact through 1500 tokens and full above.
        #[arg(long, default_value = "auto", value_parser = ["auto", "compact", "full"])]
        detail: String,
        /// Approximate token budget, independent of explicit analysis depth.
        #[arg(long, default_value_t = 7000)]
        budget: usize,
    },
    /// The past change that last extended FILE::NAME, trimmed to the parts
    /// related to it.
    Precedent {
        #[arg(required = true)]
        targets: Vec<String>,
        /// Output size in tokens (per target).
        #[arg(long, default_value_t = 6000)]
        budget: usize,
    },
    /// Apply a batch of symbol-anchored edits from stdin (or -f), all or
    /// nothing (format: hx edit --help).
    #[command(after_help = EDIT_FORMAT)]
    Edit {
        /// Read the script from this file instead of stdin.
        #[arg(short = 'f', long)]
        file: Option<PathBuf>,
        /// Commit the edits with this message (also: end the script with `@@ commit`
        /// and the message lines), so edit and commit are one call.
        #[arg(short = 'm', long)]
        message: Option<String>,
    },
    /// Record something the next agent should know, anchored to code:
    /// hx remember "notes are saved by the caller" --about FILE::NAME
    Remember {
        /// The fact, in a sentence or two.
        text: String,
        /// FILE::NAME or FILE it is about (repeatable). The fact is shown
        /// as changed when that code changes, and dropped when it is gone.
        #[arg(long, short = 'a', value_name = "FILE::NAME")]
        about: Vec<String>,
    },
    /// List the project memory, or forget a fact.
    Memory {
        #[arg(long, value_name = "ID")]
        forget: Option<String>,
    },
    /// Print source for FILE::NAME, FILE:LINE, FILE:START-END (inclusive) or NAME.
    Code {
        #[arg(required = true)]
        targets: Vec<String>,
        /// Lines shown at most per definition.
        #[arg(long, default_value_t = 400)]
        max_lines: usize,
        /// Print definitions this session was already shown, unchanged.
        #[arg(long)]
        again: bool,
        /// Report delivery counts, bytes and elapsed time on stderr.
        #[arg(long)]
        stats: bool,
    },
    /// A short project brief, the same for every agent on this repository
    /// state (layout, rules for agents, memory): for the cached part of a
    /// prompt. --write puts it into CLAUDE.md (or the file given).
    Brief {
        #[arg(long, value_name = "FILE", num_args = 0..=1, default_missing_value = "CLAUDE.md")]
        write: Option<String>,
    },
    /// List branches, or create one at a revision.
    Branch {
        name: Option<String>,
        #[arg(long, default_value = "@")]
        at: String,
    },
    /// Read or set repository config: eol (keep|lf), user, leases (warn|block), git_sync (on|off), auto_fetch (on|off), auto_pull (on|off).
    Config { key: Option<String>, value: Option<String> },
    /// Git interoperability.
    Git {
        #[command(subcommand)]
        cmd: GitCmd,
    },
    /// Hubs this repository syncs with (`hx remote add origin https://hub:7420/org/repo --token …`).
    Remote {
        #[command(subcommand)]
        cmd: RemoteCmd,
    },
    /// Send a branch to the hub (fast-forward only unless --force).
    Push {
        remote: Option<String>,
        /// Branch to push (default: current).
        #[arg(long, short)]
        branch: Option<String>,
        #[arg(long)]
        force: bool,
    },
    /// Get the hub's branches as `<remote>/<branch>`.
    Fetch { remote: Option<String> },
    /// Fetch, then merge `<remote>/<branch>` into the working copy.
    Pull {
        remote: Option<String>,
        /// Branch to pull (default: current).
        #[arg(long, short)]
        branch: Option<String>,
    },
    /// Publish the current state to GitHub as the next checkpoint: one commit, fast-forward only,
    /// never forced. Through the hub when it has a mirror (the hub is then the only writer).
    #[command(args_conflicts_with_subcommands = true)]
    Checkpoint {
        #[command(subcommand)]
        cmd: Option<CheckpointCmd>,
        /// What this checkpoint is (its commit's first line).
        #[arg(short, long)]
        message: Option<String>,
        /// Also push this tag (e.g. v0.1.0); tags start release builds.
        #[arg(long)]
        tag: Option<String>,
        /// Show what would be published, publish nothing.
        #[arg(long)]
        dry_run: bool,
        /// Checkpoint target.
        #[arg(long, default_value = "github")]
        target: String,
    },
    /// Copy a hub repository: `hx clone https://hub:7420/org/repo [dir] --token …`.
    Clone {
        url: String,
        dir: Option<PathBuf>,
        /// Hub token (else HX_HUB_TOKEN).
        #[arg(long)]
        token: Option<String>,
    },
    /// Switch the working copy to another branch (keeps unrelated edits).
    Switch {
        branch: String,
        /// Create the branch at the current change first.
        #[arg(long, short)]
        create: bool,
    },
    /// Lease a file or symbol (`path` or `path::Symbol`) so others are warned.
    Claim {
        target: String,
        /// How long: 90s, 30m, 2h, 1d.
        #[arg(long, default_value = "30m")]
        ttl: String,
        #[arg(long, short)]
        note: Option<String>,
        /// Take it even if someone else holds an overlapping lease.
        #[arg(long)]
        force: bool,
    },
    /// Release a lease (or all of yours with --all).
    Release {
        target: Option<String>,
        #[arg(long)]
        all: bool,
        /// Break someone else's lease.
        #[arg(long)]
        force: bool,
    },
    /// Who holds which leases, and what each lane is doing.
    Who,
    /// Callers and callees of a symbol: exact from a language server
    /// (rust-analyzer, clangd, gopls, pyright, ...) when one is installed,
    /// else matched by name.
    Calls {
        /// `path::Symbol`
        target: String,
        /// Name matching only (no language server).
        #[arg(long)]
        names: bool,
        /// Seconds to wait for the language server to load the project.
        #[arg(long, default_value_t = 120)]
        timeout: u64,
    },
    /// Follow live edits through the daemon (hxd): files, symbols, who made
    /// them, lease violations. `--once` waits for the next batch and exits.
    Watch {
        /// Only this file or directory.
        #[arg(long)]
        path: Option<String>,
        /// Only edits to this symbol (`Sym` or `path::Sym`).
        #[arg(long)]
        symbol: Option<String>,
        /// Events after this sequence number (default: from now).
        #[arg(long)]
        since: Option<u64>,
        /// Return after the first batch (or after --wait seconds).
        #[arg(long)]
        once: bool,
        /// Seconds to wait per poll.
        #[arg(long, default_value_t = 25)]
        wait: u64,
    },
    /// Set or clear the exec bit (`+x` / `-x`), also where the filesystem
    /// has none (Windows). Recorded by the next commit.
    Chmod {
        #[arg(allow_hyphen_values = true)]
        mode: String,
        #[arg(required = true)]
        paths: Vec<String>,
    },
    /// Save a context checkpoint: what is done, what is next.
    Mark {
        summary: String,
        #[arg(long)]
        next: Option<String>,
        /// Open question (repeatable).
        #[arg(long = "question", short = 'q')]
        questions: Vec<String>,
    },
    /// List marks (yours by default).
    Marks {
        #[arg(long, short = 'n', default_value_t = 10)]
        limit: usize,
        #[arg(long)]
        agent: Option<String>,
        /// Every agent's marks.
        #[arg(long)]
        all: bool,
        /// Delete a mark by id (prefix).
        #[arg(long = "drop", value_name = "ID")]
        drop: Option<String>,
    },
    /// Compact context to pick up where you (or a lane) left off.
    Resume {
        #[arg(long)]
        agent: Option<String>,
        /// How many marks to show.
        #[arg(long, short = 'n', default_value_t = 3)]
        limit: usize,
    },
    /// Per-agent workspaces that follow a shared branch.
    Lane {
        #[command(subcommand)]
        cmd: LaneCmd,
    },
    /// Merge another branch or change into this one (symbol-aware).
    Merge {
        /// Branch, change or rev to merge.
        rev: Option<String>,
        #[arg(long, short)]
        message: Option<String>,
        /// Leave a clean merge uncommitted.
        #[arg(long)]
        no_commit: bool,
        /// Abandon an unfinished merge and restore the files it touched.
        #[arg(long, conflicts_with = "rev")]
        abort: bool,
    },
    /// Portable, symbol-anchored patches (hxpatch/1).
    Patch {
        #[command(subcommand)]
        cmd: PatchCmd,
    },
    /// Apply one change from elsewhere onto the working copy and commit it.
    Pick {
        rev: String,
        /// Apply only; don't commit.
        #[arg(long)]
        no_commit: bool,
    },
    /// Serve the hx tools to an agent over MCP (stdio).
    Mcp {
        #[command(subcommand)]
        cmd: Option<McpCmd>,
        /// Serve these projects (each a repository, or a folder of repositories);
        /// default: the current repository.
        #[arg(long = "project", num_args = 1..)]
        projects: Vec<PathBuf>,
    },
    /// Churn heatmap: which files and symbols change most, most recently.
    Heat {
        /// Look at the last N changes.
        #[arg(long, short = 'n')]
        limit: Option<usize>,
        /// Only changes newer than this (e.g. 30d, 12h).
        #[arg(long)]
        since: Option<String>,
        /// Only paths under this prefix.
        #[arg(long)]
        path: Option<String>,
        /// Rows to show.
        #[arg(long, default_value_t = 20)]
        top: usize,
        #[arg(long, default_value = "@")]
        rev: String,
    },
    /// Build profiles from hacx.builds.toml.
    Builds,
    /// Conditional regions (#if / #[cfg]) under a build profile.
    Cond {
        /// A file (default: summary over every supported file).
        file: Option<String>,
        /// Profile name (default: the first one).
        #[arg(long, short)]
        profile: Option<String>,
        /// Macro/cfg names used and their state in the profile.
        #[arg(long)]
        macros: bool,
    },
    /// Tags with the stack of patches each adds.
    Tag {
        #[command(subcommand)]
        cmd: TagCmd,
    },
    /// Store a file (or stdin with `-`) as a blob and print its id.
    Store { file: PathBuf },
    /// Print an object's content.
    Cat { id: String },
}

#[derive(Subcommand)]
enum TagCmd {
    /// Tag a change; its stack runs from the base tag (default: nearest tagged ancestor).
    New {
        name: String,
        #[arg(long, default_value = "@")]
        at: String,
        #[arg(long, short)]
        message: Option<String>,
        /// Build profile this tag ships with.
        #[arg(long, short)]
        profile: Option<String>,
        #[arg(long)]
        base: Option<String>,
        /// Move an existing tag.
        #[arg(long)]
        force: bool,
    },
    /// All tags, newest first.
    List,
    /// A tag and its patch stack.
    Show { name: String },
    /// Patches in one tag (or rev) but not the other, matched across picks.
    Diff { a: String, b: String },
    /// Write a tag's stack as hxpatch files, oldest first.
    Export {
        name: String,
        #[arg(long, short)]
        output: PathBuf,
    },
    Rm { name: String },
}

#[derive(Subcommand)]
enum PatchCmd {
    /// Write a change as an hxpatch (JSON).
    Create {
        #[arg(default_value = "@")]
        rev: String,
        /// Output file (default: stdout).
        #[arg(long, short)]
        output: Option<PathBuf>,
        /// Build profiles the change was verified on (overrides its trailer).
        #[arg(long, value_delimiter = ',')]
        verified_on: Vec<String>,
    },
    /// Apply an hxpatch to the working copy.
    Apply {
        file: PathBuf,
        /// Report what would happen; write nothing.
        #[arg(long)]
        check: bool,
        /// Commit with the patch's message, intent and author when clean.
        #[arg(long)]
        commit: bool,
        /// Refuse when the working copy lacks a symbol the patch requires.
        #[arg(long)]
        strict: bool,
    },
}

#[derive(Subcommand)]
enum LaneCmd {
    /// Create a lane: branch lane/<name> plus its own workspace.
    New {
        name: String,
        /// Branch to follow and land on (default: current branch).
        #[arg(long)]
        onto: Option<String>,
        /// Workspace directory (default: .hacx/lanes/<name>).
        #[arg(long)]
        path: Option<PathBuf>,
        /// Agent that owns the lane.
        #[arg(long)]
        agent: Option<String>,
    },
    /// Lanes with how far ahead/behind they are.
    List,
    /// Bring a lane up to date with its branch (default: the current lane).
    Sync { name: Option<String> },
    /// Sync, then put the lane's changes on its branch.
    Land { name: Option<String> },
    /// Delete a lane and its workspace.
    Rm {
        name: String,
        #[arg(long)]
        force: bool,
    },
}

#[derive(Subcommand)]
enum RemoteCmd {
    /// Add (or update) a hub remote. The token is kept in .hacx/remotes.json.
    Add {
        name: String,
        url: String,
        /// Hub token (else HX_HUB_TOKEN; keeps the stored one when omitted).
        #[arg(long)]
        token: Option<String>,
    },
    List,
    Rm { name: String },
}

/// One-shot modes used by the hub's remote connector.
#[derive(Subcommand)]
enum McpCmd {
    /// Print the tool list as JSON.
    #[command(hide = true)]
    Tools,
    /// Run one tool: JSON arguments on stdin, `{text, isError}` on stdout.
    #[command(hide = true)]
    Call { name: String },
    /// Print the agent guidance for this repository.
    #[command(hide = true)]
    Instructions,
}

#[derive(Subcommand)]
enum CheckpointCmd {
    /// The checkpoint timeline.
    List {
        #[arg(long, default_value = "github")]
        target: String,
    },
    /// One checkpoint: its change, parent and GitHub link.
    Show {
        n: u64,
        #[arg(long, default_value = "github")]
        target: String,
    },
    /// Where checkpoints go when this machine publishes them (no hub).
    Config {
        /// Git URL or git remote name (default the first time: origin).
        #[arg(long)]
        url: Option<String>,
        /// Branch on the remote (default: the hacx branch's name).
        #[arg(long)]
        branch: Option<String>,
        /// hacx branch to publish (default: current).
        #[arg(long)]
        source: Option<String>,
        /// Export every hacx change one to one instead of one commit per checkpoint.
        #[arg(long, conflicts_with = "squash")]
        full: bool,
        /// One commit per checkpoint (the default).
        #[arg(long)]
        squash: bool,
        /// github, gitlab or other (default: from the URL; set it for self-hosted GitLab).
        #[arg(long, value_parser = ["github", "gitlab", "other"])]
        forge: Option<String>,
        /// Private SSH key to publish with (a deploy key), for ssh URLs.
        #[arg(long, conflicts_with = "no_ssh_key")]
        ssh_key: Option<PathBuf>,
        /// Go back to your own ssh setup.
        #[arg(long)]
        no_ssh_key: bool,
        #[arg(long, default_value = "github")]
        target: String,
    },
}

#[derive(Subcommand)]
enum GitCmd {
    /// Import history from a git repository (incremental).
    Import {
        /// Path to the git repository.
        #[arg(long, default_value = ".")]
        from: PathBuf,
        /// Git branch/ref to import (default: its HEAD).
        #[arg(long, default_value = "HEAD")]
        branch: String,
        /// hacx branch to write (default: current branch).
        #[arg(long)]
        into: Option<String>,
    },
    /// Export hacx history to a git repository (incremental, SHA-preserving).
    Export {
        /// Path to the git repository (created if missing).
        #[arg(long, default_value = ".")]
        to: PathBuf,
        /// Git branch to write (default: current hacx branch).
        #[arg(long)]
        branch: Option<String>,
        #[arg(long, default_value = "@")]
        rev: String,
    },
}

fn main() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = info.payload().downcast_ref::<String>().map(String::as_str).unwrap_or("");
        if msg.contains("failed printing to stdout") {
            std::process::exit(0); // reader went away (`hx log | head`)
        }
        default_hook(info);
    }));
    // `run` is one big match; unoptimized builds give it a frame larger than
    // Windows' 1 MiB main-thread stack, so run on a thread with room to spare.
    let t = std::thread::Builder::new().name("hx".into()).stack_size(16 << 20).spawn(real_main).expect("spawning main thread");
    if t.join().is_err() {
        std::process::exit(101);
    }
}

fn real_main() {
    if std::env::args().nth(1).as_deref() == Some(update::CHECK_ARG) {
        update::check();
        return;
    }
    let cli = Cli::parse();
    let json = cli.json;
    let mcp = matches!(cli.cmd, Cmd::Mcp { .. });
    if let Some(a) = &cli.agent {
        // SAFETY: single-threaded at this point.
        unsafe { std::env::set_var("HX_AGENT", a) };
    }
    // Agents announce themselves so live edits can be attributed to them.
    if let Ok(a) = std::env::var("HX_AGENT")
        && !a.trim().is_empty()
        && let Ok(repo) = open()
    {
        let cmd = std::env::args().skip(1).find(|x| !x.starts_with('-')).unwrap_or_default();
        let _ = hx_engine::coord::touch_presence(&repo, a.trim(), &cmd);
    }
    if let Err(e) = run(cli) {
        if json {
            println!("{}", json!({ "ok": false, "error": format!("{e:#}") }));
        } else {
            eprintln!("error: {e:#}");
        }
        std::process::exit(1);
    }
    update::after_command(json, mcp);
}

/// Commands that manage git following themselves don't trigger it.
static NO_SYNC: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Progress for a long git import, on one stderr line.
fn import_progress() -> impl FnMut(usize, usize) {
    use std::io::IsTerminal;
    // A live counter on a terminal; logs and agents get one line.
    let tty = std::io::stderr().is_terminal();
    let mut last = std::time::Instant::now() - std::time::Duration::from_secs(1);
    let mut started = false;
    move |done, total| {
        if !tty {
            if !started {
                started = true;
                eprintln!("hx: importing git history ({total} commits)...");
            }
            return;
        }
        if done == total || last.elapsed().as_millis() >= 200 {
            last = std::time::Instant::now();
            eprint!("\rhx: importing git history {done}/{total}");
            if done == total {
                eprintln!();
            }
        }
    }
}

/// The repository here. A folder that is only a git repository becomes a
/// hacx one on first use (history imported), and every command first picks
/// up whatever git did since the last one.
fn open() -> Result<Repo> {
    let cwd = std::env::current_dir()?;
    let skip = NO_SYNC.load(std::sync::atomic::Ordering::Relaxed);
    let found = Repo::discover(&cwd);
    // A git repository nested inside a hacx one is its own project.
    let git = if skip { None } else { hx_git::git_root(&cwd) };
    let nested = matches!((&found, &git), (Ok(r), Some(g)) if g != r.root() && g.starts_with(r.root()));
    let mut progress = import_progress();
    match found {
        Ok(mut repo) if !nested => {
            if !skip {
                match hx_engine::gitsync::sync(&mut repo, &mut progress) {
                    Ok(Some(o)) => {
                        if let Some(d) = hx_engine::gitsync::describe(&o) {
                            eprintln!("hx: {d}");
                        }
                    }
                    Ok(None) => {}
                    Err(e) => eprintln!("hx: warning: following git failed: {e:#}"),
                }
            }
            Ok(repo)
        }
        found => {
            if git.is_some()
                && let Some(repo) = hx_engine::gitsync::open_or_adopt(&cwd, &mut progress)?
            {
                eprintln!("hx: now following the git repository in {}", hx_engine::display_path(repo.root().to_path_buf()).display());
                return Ok(repo);
            }
            Ok(found?)
        }
    }
}

fn run(cli: Cli) -> Result<()> {
    let json = cli.json;
    // These manage git following themselves.
    if matches!(cli.cmd, Cmd::Git { .. } | Cmd::Config { .. } | Cmd::Init { .. }) {
        NO_SYNC.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    match cli.cmd {
        Cmd::Init { path } => {
            std::fs::create_dir_all(&path)?;
            let mut repo = Repo::init(&path)?;
            if let Some(o) = hx_engine::gitsync::sync(&mut repo, &mut import_progress())?
                && let Some(d) = hx_engine::gitsync::describe(&o)
            {
                eprintln!("hx: {d}");
            }
            let root = hx_engine::display_path(repo.root().canonicalize()?);
            emit(json, json!({ "ok": true, "root": root }), || format!("initialized hacx repo in {}", root.display()));
        }

        Cmd::Status { no_symbols } => {
            let repo = open()?;
            let head = repo.head()?;
            let base = hx_engine::flat_at(&repo, head.id)?;
            let work = hx_core::worktree::scan(&repo, false)?;
            let files = hx_engine::report(&repo, &Side::Tree(&base), &Side::Work(&work), !no_symbols)?;
            let summary = match head.id {
                Some(id) => Some((id, Change::load(&repo, id)?)),
                None => None,
            };
            let me = hx_engine::coord::agent(&repo);
            let contested = hx_engine::coord::lease_conflicts(&repo, &me, &hx_engine::coord::touched(&files))?;
            let merge_state = hx_engine::integrate::state(&repo)?;
            // What teammates pushed that this branch doesn't have (as of the
            // last fetch, which hxd may do in the background). Never fails status.
            let incoming = head
                .branch
                .as_deref()
                .and_then(|b| Some((hx_remote::default(&repo).ok()??, b)))
                .and_then(|(r, b)| hx_remote::incoming(&repo, &r.name, b).ok().flatten());
            if json {
                println!(
                    "{}",
                    json!({
                        "branch": head.branch,
                        "head": head.id,
                        "change_id": summary.as_ref().map(|s| &s.1.change_id),
                        "clean": files.is_empty(),
                        "lane": repo.lane(),
                        "merging": merge_state.as_ref().map(|st| json!({ "label": st.label, "other": st.other, "unresolved": hx_engine::integrate::unresolved(&repo, st) })),
                        "files": files,
                        "contested": contested.iter().map(|(t, l)| json!({ "target": t, "lease": l })).collect::<Vec<_>>(),
                        "incoming": incoming,
                    })
                );
            } else {
                let on = head.branch.as_deref().unwrap_or("(detached)");
                match &summary {
                    Some((id, c)) => println!("on {on} @ {} ({}) {}", id.short(), &c.change_id[..12], c.summary()),
                    None => println!("on {on} (no changes yet)"),
                }
                if files.is_empty() {
                    println!("clean");
                }
                ops::print_reports(&files);
                for (t, l) in &contested {
                    println!("! {t} is leased by {} ({} left)", l.holder, hx_engine::format_age(l.remaining()));
                }
                if let Some(i) = &incoming {
                    println!("{} has {} change(s) this branch doesn't: `hx pull` merges them (nothing is merged until you do)", i.remote_branch, i.count);
                }
                if let Some(st) = &merge_state {
                    let left = hx_engine::integrate::unresolved(&repo, st);
                    if left.is_empty() {
                        println!("merging {}: resolved — `hx commit` to finish", st.label);
                    } else {
                        println!("merging {}: unresolved {} (or `hx merge --abort`)", st.label, left.join(", "));
                    }
                }
            }
        }

        Cmd::Diff { revs, symbol, stat, context } => {
            let repo = open()?;
            // Arguments that aren't revisions but exist on disk are paths (like git).
            let args = revs;
            let (mut revs, mut paths): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
            let mut after_dashes = false;
            for a in args {
                if a == "--" {
                    after_dashes = true;
                } else if after_dashes || (rev::resolve(&repo, &a).is_err() && std::path::Path::new(&a).exists()) {
                    paths.push(hx_engine::repo_rel(&repo, &a)?);
                } else {
                    revs.push(a);
                }
            }
            let mut work;
            let (mut old_flat, mut new_side_flat);
            match revs.as_slice() {
                [] => {
                    old_flat = hx_engine::flat_at(&repo, repo.head()?.id)?;
                    work = hx_core::worktree::scan(&repo, false)?;
                    new_side_flat = None;
                }
                [a] => {
                    old_flat = hx_engine::flat_at(&repo, Some(rev::resolve(&repo, a)?))?;
                    work = hx_core::worktree::scan(&repo, false)?;
                    new_side_flat = None;
                }
                [a, b] => {
                    old_flat = hx_engine::flat_at(&repo, Some(rev::resolve(&repo, a)?))?;
                    new_side_flat = Some(hx_engine::flat_at(&repo, Some(rev::resolve(&repo, b)?))?);
                    work = Default::default();
                }
                _ => bail!("diff takes at most two revisions"),
            }
            if !paths.is_empty() {
                let keep = |p: &String| paths.iter().any(|s| s.is_empty() || p == s || p.strip_prefix(s.as_str()).is_some_and(|r| r.starts_with('/')));
                old_flat.retain(|p, _| keep(p));
                work.retain(|p, _| keep(p));
                if let Some(f) = new_side_flat.as_mut() {
                    f.retain(|p, _| keep(p));
                }
            }
            let new_side = match &new_side_flat {
                Some(f) => Side::Tree(f),
                None => Side::Work(&work),
            };
            ops::diff_cmd(&repo, &Side::Tree(&old_flat), &new_side, symbol.as_deref(), stat, context, json)?;
        }

        Cmd::Commit { message, intent, author, amend, verified_on } => {
            let mut repo = open()?;
            let mut message = match message {
                Some(m) => m,
                None => match hx_engine::integrate::state(&repo)? {
                    Some(st) => st.message,
                    None => bail!("a message is required (-m)"),
                },
            };
            if !verified_on.is_empty() {
                for p in &verified_on {
                    hx_engine::builds::find(&repo, p)?;
                }
                let sep = if hx_engine::trailer(&message, "Picked-From").is_some() { "\n" } else { "\n\n" };
                message = format!("{}{sep}Verified-On: {}", message.trim_end(), verified_on.join(", "));
            }
            let summary = message.lines().next().unwrap_or("").to_string();
            let out = hx_engine::commit(&mut repo, message, intent, author, amend)?;
            if !amend
                && let Ok(c) = hx_core::change::Change::load(&repo, out.id)
                && let Ok(files) = hx_engine::change_report(&repo, &c)
            {
                let changed: Vec<String> = files
                    .iter()
                    .flat_map(|f| {
                        let syms: Vec<String> = f
                            .symbols
                            .iter()
                            .flatten()
                            .filter(|s| s.status != hx_symbols::SymbolStatus::Removed)
                            .map(|s| format!("{}::{}", f.path, s.path))
                            .collect();
                        if syms.is_empty() && !hx_engine::is_catalog(&f.path) { vec![f.path.clone()] } else { syms }
                    })
                    .collect();
                let _ = hx_engine::memory::on_commit(&repo, &out.id.short(), &summary, changed);
            }
            emit(json, serde_json::to_value(&out)?, || {
                let mut s = format!(
                    "{} {} ({}) {} file(s){}",
                    if amend { "amended" } else { "committed" },
                    out.id.short(),
                    &out.change_id[..12],
                    out.files,
                    if out.symbols > 0 { format!(", {} symbol(s)", out.symbols) } else { String::new() }
                );
                for w in &out.lease_warnings {
                    s.push_str(&format!("\n! {w}"));
                }
                s
            });
        }

        Cmd::Log { rev: spec, limit, symbols, symbol } => {
            let repo = open()?;
            let Some(tip) = (if spec == "@" { repo.head()?.id } else { Some(rev::resolve(&repo, &spec)?) }) else {
                emit(json, json!([]), || "no changes yet".into());
                return Ok(());
            };
            ops::log_cmd(&repo, tip, limit, symbols, symbol.as_deref(), json)?;
        }

        Cmd::Show { rev: spec, stat } => {
            let repo = open()?;
            let id = rev::resolve(&repo, &spec)?;
            ops::show_cmd(&repo, id, stat, json)?;
        }

        Cmd::Origin { target, rev: at } => {
            let repo = open()?;
            ops::origin_cmd(&repo, &target, at.as_deref(), json)?;
        }

        Cmd::Why { symbol, file, limit } => {
            let repo = open()?;
            let Some(tip) = repo.head()?.id else {
                emit(json, json!({ "events": [] }), || "no changes yet".into());
                return Ok(());
            };
            let file = file.map(|f| hx_engine::repo_rel(&repo, &f)).transpose()?;
            let ev = hx_engine::history::symbol_history(&repo, tip, &symbol, file.as_deref(), limit)?;
            ops::why_print(&repo, &symbol, &ev, json)?;
        }

        Cmd::Daemon { action } => {
            let repo = open()?;
            ops::daemon_cmd(&repo, &action, json)?;
        }

        Cmd::Grep { pattern, paths, ignore_case, word, fixed, max, per_file, .. } => {
            let repo = open()?;
            let paths = paths.iter().map(|p| hx_engine::repo_rel(&repo, p)).collect::<Result<Vec<_>>>()?;
            let opts = hx_engine::nav::GrepOpts { pattern, paths, ignore_case, word, fixed, max, per_file };
            let out = hx_engine::nav::grep(&repo, &opts)?;
            emit(json, serde_json::to_value(&out)?, || hx_engine::nav::grep_text(&out));
        }

        Cmd::Explore { terms, paths, budget, detail } => {
            use hx_engine::explore::{Detail, ExploreOpts, explore_with_detail};
            let mode = match detail.as_str() {
                "compact" => Detail::Compact,
                "full" => Detail::Full,
                _ => Detail::Auto,
            };
            let repo = open()?;
            let paths = paths.iter().map(|p| hx_engine::repo_rel(&repo, p)).collect::<Result<Vec<_>>>()?;
            let terms = terms.iter().flat_map(|t| t.split([',', ' '])).filter(|t| !t.is_empty()).map(str::to_string).collect();
            let out = explore_with_detail(&repo, &ExploreOpts { terms, paths, budget }, mode)?;
            emit(json, json!({ "text": out }), || out.clone());
        }

        Cmd::Precedent { targets, budget } => {
            let repo = open()?;
            let Some(tip) = repo.head()?.id else { anyhow::bail!("no changes yet") };
            let mut parts = Vec::new();
            for t in &targets {
                let Some((f, name)) = t.split_once("::") else { anyhow::bail!("{t}: expected <file>::<name>") };
                let f = hx_engine::repo_rel(&repo, f)?;
                parts.push(hx_engine::precedent::precedent(&repo, tip, &f, name, budget)?);
            }
            let out = parts.join("\n\n");
            emit(json, json!({ "text": out }), || out.clone());
        }

        Cmd::Edit { file, message } => {
            let repo = open()?;
            let bytes = match file {
                Some(f) => std::fs::read(&f).with_context(|| format!("reading {}", f.display()))?,
                None => {
                    let mut b = Vec::new();
                    std::io::Read::read_to_end(&mut std::io::stdin(), &mut b)?;
                    b
                }
            };
            let (script, in_script) = split_commit(&decode_script(bytes));
            let message = message.or(in_script);
            let ops = hx_engine::edit::parse(&script, |p| hx_engine::repo_rel(&repo, p))?;
            let out = hx_engine::edit::apply(&repo, &ops)?;
            let tests = hx_engine::edit::tests_touching(&repo, &out);
            emit(json, json!({ "files": serde_json::to_value(&out)?, "tests": tests }), || {
                let mut t = hx_engine::edit::text(&out);
                if !tests.is_empty() {
                    t.push_str("\n\nTESTS that use what this edit changed (if their expectations change, fix them in your next hx edit; no search needed):\n");
                    t.push_str(&tests.iter().map(|l| format!("  {l}")).collect::<Vec<_>>().join("\n"));
                }
                t
            });
            if let Some(message) = message {
                drop(repo);
                return run(Cli { json, agent: None, cmd: Cmd::Commit { message: Some(message), intent: None, author: None, amend: false, verified_on: Vec::new() } });
            }
        }

        Cmd::Remember { text, about } => {
            let repo = open()?;
            let about = about
                .iter()
                .map(|a| match a.split_once("::") {
                    Some((f, s)) => Ok(format!("{}::{s}", hx_engine::repo_rel(&repo, f)?)),
                    None => hx_engine::repo_rel(&repo, a),
                })
                .collect::<Result<Vec<_>>>()?;
            let by = std::env::var("HX_AGENT").unwrap_or_default();
            let f = hx_engine::memory::remember(&repo, &text, &about, &by)?;
            emit(json, serde_json::to_value(&f)?, || format!("remembered {} ({} anchor(s))", f.id, f.anchors.len()));
        }

        Cmd::Memory { forget } => {
            let repo = open()?;
            match forget {
                Some(id) => {
                    let n = hx_engine::memory::forget(&repo, &id)?;
                    emit(json, json!({ "forgot": n }), || format!("forgot {n} fact(s)"));
                }
                None => {
                    let t = hx_engine::memory::list_text(&repo);
                    emit(json, json!({ "facts": hx_engine::memory::facts(&repo), "trails": hx_engine::memory::trails(&repo) }), || t.clone());
                }
            }
        }

        Cmd::Code { targets, max_lines, again, stats } => {
            let started = std::time::Instant::now();
            let repo = open()?;
            let mut all = Vec::new();
            hx_engine::memory::note_read(&repo, &targets);
            // One bad target doesn't cost the others: it is named at the end.
            let mut failed = Vec::new();
            for t in &targets {
                match hx_engine::nav::Target::parse(t, |p| hx_engine::repo_rel(&repo, p)).and_then(|t| hx_engine::nav::code(&repo, &t, max_lines)) {
                    Ok(cs) => all.extend(cs),
                    Err(e) => failed.push(format!("{t}: {e}")),
                }
            }
            if all.is_empty() && !failed.is_empty() {
                bail!("{}", failed.join("\n"));
            }
            // In one agent session, a definition already shown unchanged is
            // named, not printed again: it is still in the agent's context.
            let session = std::env::var("HX_SESSION").unwrap_or_default();
            let shown = hx_engine::memory::Shown::load(&repo, &session);
            let mut shown_again = Vec::new();
            let mut cached_bytes = 0usize;
            let mut fresh = Vec::new();
            let mut keys = Vec::new();
            let mut unique = std::collections::HashSet::new();
            for c in all {
                let label = if c.symbol.kind == "range" {
                    format!("{}:{}", c.file, c.symbol.path)
                } else {
                    format!("{}::{}", c.file, c.symbol.path)
                };
                // Include source location so overloads and ranges cannot mask one another.
                let key = format!("{}:{}-{}:{}", label, c.symbol.start_line, c.symbol.end_line, c.symbol.kind);
                if !unique.insert(key.clone()) {
                    continue;
                }
                let body = c.lines.join("\n");
                if !again && shown.contains(&key, &body) {
                    cached_bytes += body.len();
                    shown_again.push(label);
                } else {
                    keys.push((key, body));
                    fresh.push(c);
                }
            }
            let (complete, output_bytes);
            if json {
                let output = serde_json::to_string(&fresh)?;
                complete = fresh.len();
                output_bytes = output.len() + 1;
                println!("{output}");
                shown.record(keys);
            } else {
                let mut t = String::new();
                let mut later = Vec::new();
                let mut delivered = Vec::new();
                if fresh.len() > 1 {
                    t.push_str(&format!("{} definitions\n", fresh.len()));
                }
                for (c, key) in fresh.iter().zip(keys) {
                    let one = hx_engine::nav::code_text(std::slice::from_ref(c));
                    if t.len() + one.len() > 26_000 && !delivered.is_empty() {
                        later.push(format!("{}:{}-{} ({})", c.file, c.symbol.start_line, c.symbol.end_line, c.symbol.path));
                    } else {
                        let begin = t.len();
                        t.push_str(&one);
                        delivered.push((begin, t.len(), c, key));
                        t.push('\n');
                    }
                }
                if !later.is_empty() {
                    t.push_str(&format!("\n(not printed, request separately: {})", later.join(", ")));
                }
                if !failed.is_empty() {
                    t.push_str(&format!("\n(could not show: {})", failed.join("; ")));
                }
                if !shown_again.is_empty() {
                    t.push_str(&format!("\n(already shown earlier in this session and unchanged since: {}; ask with again (--again) to print them)", shown_again.join(", ")));
                }
                let visible = visible_bytes(&t);
                // A clipped definition is still retryable. Count complete numbered
                // lines only, excluding its header and any previous definitions.
                let clipped = delivered.iter().find(|(begin, end, c, _)|
                    *begin <= visible && visible < *end && c.symbol.kind != "outline");
                let output = if let Some((begin, _, c, _)) = clipped {
                    let rows = t[*begin..visible].lines().count().saturating_sub(1);
                    let next = c.symbol.start_line + rows;
                    let end = c.symbol.end_line.min(next.saturating_add(99));
                    if next <= end {
                        format!("{}\n[… source left out. Continue with {}:{next}-{end}]", &t[..visible], c.file)
                    } else {
                        cap_output(t)
                    }
                } else {
                    cap_output(t)
                };
                println!("{}", output.trim());
                let complete_keys: Vec<_> = delivered.into_iter()
                    .take_while(|(_, end, _, _)| *end <= visible).map(|(_, _, _, key)| key).collect();
                complete = complete_keys.len();
                output_bytes = output.trim().len() + 1;
                shown.record(complete_keys);
            }
            if stats {
                eprintln!("hx code: delivered={complete} deferred={} cached={} cached_source_bytes={cached_bytes} stdout_bytes={output_bytes} elapsed_ms={}",
                    fresh.len() - complete, shown_again.len(), started.elapsed().as_millis());
            }
        }

        Cmd::Brief { write } => {
            let repo = open()?;
            match write {
                Some(f) => {
                    let f = hx_engine::repo_rel(&repo, &f)?;
                    // The rules come from that very file when it is CLAUDE.md or AGENTS.md.
                    let text = hx_engine::brief::brief(&repo, &hx_engine::brief::BriefOpts { rules: false, ..Default::default() })?;
                    let text = format!("{text}\n{}", BRIEF_WORKFLOW);
                    let changed = hx_engine::brief::write_into(&repo, &f, &text)?;
                    emit(json, json!({ "file": f, "changed": changed }), || if changed { format!("brief written to {f}") } else { format!("{f}: brief already up to date") });
                }
                None => {
                    let text = hx_engine::brief::brief(&repo, &Default::default())?;
                    emit(json, json!({ "text": text }), || text.clone());
                }
            }
        }

        Cmd::Symbols { file, rev: at, grep, kind } => {
            let repo = open()?;
            let file = hx_engine::repo_rel(&repo, &file)?;
            let data = match at {
                Some(r) => {
                    let flat = hx_engine::flat_at(&repo, Some(rev::resolve(&repo, &r)?))?;
                    let e = flat.get(&file).with_context(|| format!("{file} not in {r}"))?;
                    repo.get_kind(e.id, ObjectKind::Blob)?
                }
                None => hx_core::worktree::read_file(&repo, &file).with_context(|| format!("reading {file}"))?,
            };
            let mut a = hx_symbols::analyze(&file, &data).with_context(|| format!("no symbol support for {file}"))?;
            let filtered = grep.is_some() || !kind.is_empty();
            a.symbols = hx_engine::nav::outline(&a.symbols, &kind, grep.as_deref());
            if json {
                println!("{}", json!({ "file": file, "analysis": a }));
            } else {
                for s in &a.symbols {
                    let vis = match s.visibility {
                        hx_symbols::Visibility::Public => "pub",
                        hx_symbols::Visibility::Module => "mod",
                        hx_symbols::Visibility::Private => "priv",
                    };
                    println!("{:>5}-{:<5} {:<4} {:<10} {}", s.start_line, s.end_line, vis, s.kind, s.path);
                }
                if !a.imports.is_empty() && !filtered {
                    println!("imports: {}", a.imports.join(", "));
                }
            }
        }

        Cmd::Branch { name, at } => {
            let repo = open()?;
            match name {
                Some(n) => {
                    let id = rev::resolve(&repo, &at)?;
                    repo.write_branch(&n, id)?;
                    emit(json, json!({ "branch": n, "id": id }), || format!("branch {n} at {}", id.short()));
                }
                None => {
                    let cur = repo.head()?.branch;
                    let list = repo.branches()?;
                    if json {
                        let v: Vec<_> = list.iter().map(|(n, id)| json!({ "name": n, "id": id, "current": Some(n) == cur.as_ref() })).collect();
                        println!("{}", json!(v));
                    } else {
                        for (n, id) in list {
                            let mark = if Some(&n) == cur.as_ref() { '*' } else { ' ' };
                            println!("{mark} {n} {}", id.short());
                        }
                    }
                }
            }
        }

        Cmd::Config { key, value } => {
            let mut repo = open()?;
            let mut cfg = repo.config().clone();
            match (key.as_deref(), value) {
                (None, _) => {
                    emit(json, serde_json::to_value(&cfg)?, || serde_json::to_string_pretty(&cfg).unwrap());
                    return Ok(());
                }
                (Some("eol"), Some(v)) => {
                    cfg.eol = match v.as_str() {
                        "keep" => Eol::Keep,
                        "lf" => Eol::Lf,
                        _ => bail!("eol must be keep or lf"),
                    }
                }
                (Some("user"), Some(v)) => cfg.user = Some(v),
                (Some("leases"), Some(v)) => {
                    cfg.leases = match v.as_str() {
                        "warn" => hx_core::LeasePolicy::Warn,
                        "block" => hx_core::LeasePolicy::Block,
                        _ => bail!("leases must be warn or block"),
                    }
                }
                (Some("git_sync"), Some(v)) => {
                    cfg.git_sync = match v.as_str() {
                        "on" | "true" => true,
                        "off" | "false" => false,
                        _ => bail!("git_sync must be on or off"),
                    }
                }
                (Some("auto_fetch"), Some(v)) => {
                    cfg.auto_fetch = match v.as_str() {
                        "on" | "true" => true,
                        "off" | "false" => false,
                        _ => bail!("auto_fetch must be on or off"),
                    }
                }
                (Some("auto_pull"), Some(v)) => {
                    cfg.auto_pull = match v.as_str() {
                        "on" | "true" => true,
                        "off" | "false" => false,
                        _ => bail!("auto_pull must be on or off"),
                    }
                }
                (Some(k @ ("eol" | "user" | "leases" | "git_sync" | "auto_fetch" | "auto_pull")), None) => {
                    let v = serde_json::to_value(&cfg)?[k].clone();
                    emit(json, json!({ k: v }), || v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()));
                    return Ok(());
                }
                (Some(k), _) => bail!("unknown config key {k} (known: eol, user, leases, git_sync, auto_fetch, auto_pull)"),
            }
            repo.save_config(cfg.clone())?;
            emit(json, json!({ "ok": true }), || "ok".into());
        }

        Cmd::Git { cmd } => match cmd {
            GitCmd::Import { from, branch, into } => {
                let mut repo = open()?;
                let into = match into {
                    Some(b) => b,
                    None => repo.head()?.branch.unwrap_or_else(|| "main".into()),
                };
                let st = hx_git::import(&mut repo, &from, &branch, &into)?;
                let tags = hx_engine::gitsync::import_git_tags(&repo, &from)?;
                let mut v = serde_json::to_value(&st)?;
                v["tags"] = json!(tags);
                emit(json, v, || {
                    format!(
                        "imported {} change(s) into {} ({} already present){}{}",
                        st.imported,
                        st.branch,
                        st.skipped,
                        if st.eol == Eol::Lf { "; eol=lf to match git autocrlf" } else { "" },
                        if tags.is_empty() { String::new() } else { format!("; tags: {}", tags.join(", ")) }
                    )
                });
            }
            GitCmd::Export { to, branch, rev: spec } => {
                let repo = open()?;
                let id = rev::resolve(&repo, &spec)?;
                let branch = match branch {
                    Some(b) => b,
                    None => repo.head()?.branch.unwrap_or_else(|| "main".into()),
                };
                let st = hx_git::export(&repo, &to, id, &branch)?;
                let mut tags = Vec::new();
                for t in hx_engine::tags::list(&repo)? {
                    if hx_git::export_tag(&repo, &to, &t.name, t.target, t.message.as_deref())?.is_some() {
                        tags.push(t.name);
                    }
                }
                let mut v = serde_json::to_value(&st)?;
                v["tags"] = json!(tags);
                emit(json, v, || {
                    format!(
                        "exported {} new commit(s) to git {} at {}{}{}",
                        st.exported,
                        st.branch,
                        &st.tip[..12],
                        if st.index_synced { " (git index refreshed)" } else { "" },
                        if tags.is_empty() { String::new() } else { format!("; tags: {}", tags.join(", ")) }
                    )
                });
            }
        },

        Cmd::Remote { cmd } => match cmd {
            RemoteCmd::Add { name, url, token } => online::remote_add(&open()?, &name, &url, token, json)?,
            RemoteCmd::List => online::remote_list(&open()?, json)?,
            RemoteCmd::Rm { name } => online::remote_rm(&open()?, &name, json)?,
        },
        Cmd::Push { remote, branch, force } => online::push(&open()?, remote.as_deref(), branch, force, json)?,
        Cmd::Fetch { remote } => {
            online::fetch(&open()?, remote.as_deref(), json)?;
        }
        Cmd::Pull { remote, branch } => online::pull(&mut open()?, remote.as_deref(), branch, json)?,
        Cmd::Clone { url, dir, token } => online::clone(&url, dir.as_deref(), token, json)?,
        Cmd::Checkpoint { cmd, message, tag, dry_run, target } => match cmd {
            None => checkpoint::publish(&open()?, &target, message, tag, dry_run, json)?,
            Some(CheckpointCmd::List { target }) => checkpoint::list(&open()?, &target, json)?,
            Some(CheckpointCmd::Show { n, target }) => checkpoint::show(&open()?, &target, n, json)?,
            Some(CheckpointCmd::Config { url, branch, source, full, squash, forge, ssh_key, no_ssh_key, target }) => {
                use hx_git::checkpoint::{Forge, History};
                let history = match (full, squash) {
                    (true, _) => Some(History::Full),
                    (_, true) => Some(History::Squash),
                    _ => None,
                };
                let forge = forge.map(|f| match f.as_str() {
                    "github" => Forge::Github,
                    "gitlab" => Forge::Gitlab,
                    _ => Forge::Other,
                });
                let ssh_key = if no_ssh_key { Some(None) } else { ssh_key.map(Some) };
                let c = hx_remote::checkpoint::Config { url, branch, source, history, forge, ssh_key };
                checkpoint::config(&open()?, &target, c, json)?
            }
        },
        Cmd::Switch { branch, create } => agent::switch(&open()?, &branch, create, json)?,
        Cmd::Claim { target, ttl, note, force } => agent::claim(&open()?, &target, &ttl, note, force, json)?,
        Cmd::Release { target, all, force } => agent::release(&open()?, target.as_deref(), all, force, json)?,
        Cmd::Who => agent::who(&open()?, json)?,
        Cmd::Calls { target, names, timeout } => ops::calls(&open()?, &target, names, timeout, json)?,
        Cmd::Watch { path, symbol, since, once, wait } => ops::watch(&open()?, path, symbol, since, once, wait, json)?,
        Cmd::Chmod { mode, paths } => {
            let exec = match mode.as_str() {
                "+x" => true,
                "-x" => false,
                m => anyhow::bail!("mode must be +x or -x, not {m:?}"),
            };
            let repo = open()?;
            let rel = paths.iter().map(|p| hx_engine::repo_rel(&repo, p)).collect::<anyhow::Result<Vec<_>>>()?;
            hx_core::worktree::set_exec(&repo, &rel, exec)?;
            if json {
                println!("{}", serde_json::json!({ "exec": exec, "paths": rel }));
            } else {
                println!("{mode} {}", rel.join(" "));
            }
        }
        Cmd::Mark { summary, next, questions } => agent::mark(&open()?, summary, next, questions, json)?,
        Cmd::Marks { limit, agent: a, all, drop } => agent::marks(&open()?, limit, a, all, drop, json)?,
        Cmd::Resume { agent: a, limit } => agent::resume(&open()?, a.as_deref(), limit, json)?,
        Cmd::Lane { cmd } => {
            let op = match cmd {
                LaneCmd::New { name, onto, path, agent } => agent::LaneOp::New { name, onto, path, agent },
                LaneCmd::List => agent::LaneOp::List,
                LaneCmd::Sync { name } => agent::LaneOp::Sync { name },
                LaneCmd::Land { name } => agent::LaneOp::Land { name },
                LaneCmd::Rm { name, force } => agent::LaneOp::Rm { name, force },
            };
            agent::lane_cmd(&open()?, op, json)?;
        }
        Cmd::Merge { rev: spec, message, no_commit, abort } => {
            let mut repo = open()?;
            if abort {
                let files = hx_engine::integrate::abort(&repo)?;
                emit(json, json!({ "aborted": true, "restored": files }), || format!("merge aborted; {} file(s) restored", files.len()));
            } else {
                let spec = spec.context("name a branch or change to merge")?;
                let id = rev::resolve(&repo, &spec)?;
                let out = hx_engine::integrate::merge(&mut repo, id, &spec, message, !no_commit)?;
                ops::merge_print(&spec, &out, json)?;
            }
        }
        Cmd::Patch { cmd } => match cmd {
            PatchCmd::Create { rev: spec, output, verified_on } => {
                let repo = open()?;
                let mut p = hx_engine::patch::create(&repo, rev::resolve(&repo, &spec)?)?;
                if !verified_on.is_empty() {
                    for name in &verified_on {
                        hx_engine::builds::find(&repo, name)?;
                    }
                    p.verified_on = verified_on;
                }
                let text = serde_json::to_string_pretty(&p)?;
                match output {
                    Some(f) => {
                        std::fs::write(&f, text + "\n").with_context(|| format!("writing {}", f.display()))?;
                        emit(json, json!({ "written": f, "files": p.files.len() }), || format!("wrote {} ({} file(s))", f.display(), p.files.len()));
                    }
                    None => println!("{text}"),
                }
            }
            PatchCmd::Apply { file, check, commit, strict } => {
                let mut repo = open()?;
                let p: hx_engine::patch::Patch = serde_json::from_slice(&std::fs::read(&file).with_context(|| format!("reading {}", file.display()))?)
                    .context("not an hxpatch")?;
                ops::apply_print(&mut repo, &p, check, commit, strict, json)?;
            }
        },
        Cmd::Pick { rev: spec, no_commit } => {
            let mut repo = open()?;
            let p = hx_engine::patch::create(&repo, rev::resolve(&repo, &spec)?)?;
            ops::apply_print(&mut repo, &p, false, !no_commit, false, json)?;
        }
        Cmd::Mcp { cmd, projects } => match cmd {
            None => mcp::serve(&projects)?,
            Some(McpCmd::Tools) => mcp::once(mcp::Once::Tools)?,
            Some(McpCmd::Call { name }) => mcp::once(mcp::Once::Call(name))?,
            Some(McpCmd::Instructions) => mcp::once(mcp::Once::Instructions)?,
        },
        Cmd::Heat { limit, since, path, top, rev: spec } => human::heat(&open()?, &spec, limit, since, path, top, json)?,
        Cmd::Builds => human::builds(&open()?, json)?,
        Cmd::Cond { file, profile, macros } => human::cond(&open()?, file, profile, macros, json)?,
        Cmd::Tag { cmd } => {
            let repo = open()?;
            match cmd {
                TagCmd::New { name, at, message, profile, base, force } => {
                    human::tag_new(&repo, &name, &at, message, profile, base, force, json)?
                }
                TagCmd::List => human::tag_list(&repo, json)?,
                TagCmd::Show { name } => human::tag_show(&repo, &name, json)?,
                TagCmd::Diff { a, b } => human::tag_diff(&repo, &a, &b, json)?,
                TagCmd::Export { name, output } => human::tag_export(&repo, &name, &output, json)?,
                TagCmd::Rm { name } => {
                    hx_engine::tags::delete(&repo, &name)?;
                    emit(json, json!({ "deleted": name }), || format!("deleted tag {name}"));
                }
            }
        }

        Cmd::Store { file } => {
            let repo = open()?;
            let data = if file.as_os_str() == "-" {
                let mut buf = Vec::new();
                std::io::stdin().read_to_end(&mut buf)?;
                buf
            } else {
                std::fs::read(&file).with_context(|| format!("reading {}", file.display()))?
            };
            let id = repo.put(ObjectKind::Blob, &data)?;
            emit(json, json!({ "id": id, "kind": "blob", "size": data.len() }), || id.to_hex());
        }

        Cmd::Cat { id } => {
            let repo = open()?;
            let id = repo.resolve_prefix(&id)?;
            let (kind, data) = repo.get(id)?;
            if json {
                let text = String::from_utf8_lossy(&data);
                println!("{}", json!({ "id": id, "kind": kind, "size": data.len(), "content": text }));
            } else {
                std::io::stdout().write_all(&data)?;
            }
        }
    }
    Ok(())
}

fn emit(json: bool, value: serde_json::Value, text: impl FnOnce() -> String) {
    if json {
        println!("{value}");
    } else {
        println!("{}", cap_output(text()));
    }
}

/// Agent tools show about 30 KB of a command's output inline; past that the
/// output is saved to a file the agent then reads back whole, in an extra
/// call. So text output stops at a line before that (HX_MAX_OUTPUT bytes,
/// default 28000; 0 = no limit) and says what was left out.
fn visible_bytes(text: &str) -> usize {
    let cap = std::env::var("HX_MAX_OUTPUT").ok().and_then(|v| v.parse::<usize>().ok()).unwrap_or(28_000);
    if cap == 0 || text.len() <= cap {
        return text.len();
    }
    text.as_bytes()[..cap].iter().rposition(|&b| b == b'\n').unwrap_or(0)
}

fn cap_output(text: String) -> String {
    let cut = visible_bytes(&text);
    if cut == text.len() {
        return text;
    }
    let left = text[cut..].lines().count();
    format!(
        "{}\n[… {left} more line(s), {} KB, left out: a tool shows only ~30 KB inline. Ask for less (a narrower target or path) instead of re-reading this]",
        &text[..cut],
        (text.len() - cut) / 1024
    )
}

/// An edit script as a file or a pipe may hold it: UTF-8 with or without a
/// BOM, or UTF-16 (what Windows PowerShell's `>` and Out-File write).
fn decode_script(b: Vec<u8>) -> String {
    let utf16 = |b: &[u8], le: bool| -> String {
        let units: Vec<u16> = (0..b.len() / 2).map(|i| [b[2 * i], b[2 * i + 1]]).map(|c| if le { u16::from_le_bytes(c) } else { u16::from_be_bytes(c) }).collect();
        String::from_utf16_lossy(&units)
    };
    match b.as_slice() {
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        [0xFF, 0xFE, rest @ ..] => utf16(rest, true),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, false),
        // UTF-16LE without a BOM: ASCII text with a zero every other byte.
        [_, 0, _, 0, ..] if b.len().is_multiple_of(2) && b.iter().skip(1).step_by(2).take(200).all(|&x| x == 0) => utf16(&b, true),
        _ => String::from_utf8_lossy(&b).into_owned(),
    }
}

/// `@@ commit` ends an edit script: the lines after it are the commit
/// message, so edits and commit are one call (and no shell quoting).
fn split_commit(script: &str) -> (String, Option<String>) {
    let mut ops = Vec::new();
    let mut lines = script.lines();
    for l in lines.by_ref() {
        if l.trim_end() == "@@ commit" || l.trim_start().starts_with("@@ commit ") {
            let head = l.trim().trim_start_matches("@@ commit").trim().to_string();
            let rest: Vec<&str> = lines.collect();
            let msg = [head.as_str()].into_iter().chain(rest).collect::<Vec<_>>().join("\n").trim().to_string();
            return (ops.join("\n"), (!msg.is_empty()).then_some(msg));
        }
        ops.push(l);
    }
    (script.to_string(), None)
}

