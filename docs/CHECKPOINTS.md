# Checkpoints: publishing to GitHub or GitLab from a self-hosted hub

Status: **design** (2026-12-09). Nothing here is implemented yet.

## 1. The model in one paragraph

Each person or company runs **its own hub** (`hxhub`). Day-to-day work happens there: everyone pushes and pulls hacx changes, sees each other live, holds leases and shares agent memory. **GitHub is not where work happens; it is where finished states are published.** A *checkpoint* is a deliberate decision to publish the current state of a hub branch. The hub, and only the hub, turns it into one commit and pushes that commit to GitHub. GitHub then gives you what it is good at: a browsable public or private copy, CI, releases, an off-site backup and a place for outsiders to open pull requests.

```
  laptop A ─┐  hx push / pull (every change, live presence, memory, leases)
  laptop B ─┼──────────────►  hxhub (self-hosted; the source of truth)
  agent  C ─┘                        │
                                     │  hx checkpoint -m "…"  (the hub is the ONLY writer)
                                     ▼
                              GitHub repo (one commit per checkpoint; CI, releases)
```

Not to be confused with `hx mark`, which saves an agent's *context* (what is done, what is next). A checkpoint publishes *code*.

## 2. Why pushes cannot conflict

Push conflicts happen when two writers update the same branch from different starting points. The design removes each way that can happen:

| Rule | What it prevents |
|---|---|
| **One writer.** Only the hub pushes to the GitHub branches it publishes, using a credential that lives only on the hub. People and agents never push those branches. A GitHub branch ruleset enforces this: only the hub's deploy key or GitHub App may push them. | Two people racing to push |
| **One checkpoint at a time.** The hub takes a per-repository lock while it publishes. Checkpoints are numbered 1, 2, 3… per branch. | Two checkpoints racing on the hub |
| **Append-only.** A checkpoint commit's parent is always the GitHub branch's current tip, and that tip must already be part of the published hacx history. The push is a plain fast-forward and **never** forced. | Rewritten or lost history on GitHub |
| **Drift is detected, not overwritten.** Before pushing, the hub reads the GitHub branch. If its tip is not the last checkpoint on record, someone wrote to GitHub directly. The hub then stops and imports that work (see §5). | Silently discarding work that landed on GitHub |

Because the hub prepares every checkpoint from its own copy, two people asking for a checkpoint at the same moment simply get checkpoint *n* and *n + 1*. The second request publishes whatever is newer, or reports "nothing new since checkpoint *n*".

## 3. What a checkpoint publishes

One git commit per checkpoint on the mapped GitHub branch (hub `main` → GitHub `main` by default):

- **Tree:** the exact files of the hub branch at the checkpointed change.
- **Parent:** the GitHub branch's tip: the previous checkpoint, or the GitHub commit that was merged in after it (§5). Either way the push is a fast-forward.
- **Message:** the checkpoint message, then a short list of the changes it contains (their subjects and authors), then trailers:

```
Checkpoint 12: notes panel and the release workflow

- release: macOS on Intel runners (Leandro)
- hx-cli: UTF-16 decoding without chunks_exact (agent claude-3)
…

Hacx-Checkpoint: 12
Hacx-Source: rpvwnynuqmunqxyzopvlrtksmwuvnoyl
```

- **Optional tag:** `hx checkpoint -m "…" --tag v0.1.0` also pushes the tag, which starts the release workflow.

**Squashed by default.** Work in progress, agent experiments and internal messages stay on the hub; GitHub sees one clean commit per checkpoint. A repository can opt into full history (`hx checkpoint config --full`, `hxhub mirror add --full`): every hub change is exported one to one (the existing SHA-preserving `hx git export`), and the checkpoint only decides how far to publish. Full history lets you rebuild a hub from GitHub alone, at the cost of publishing everything.

**Never published:** agent memory (`hx remember`), marks, leases, presence, hub users and tokens. They stay on the hub. A repository can opt in to publishing memory as `.hacx/memory.json` if it wants agents on plain clones to see it.

## 4. Commands

| Command | Who | What |
|---|---|---|
| `hx checkpoint -m "message"` | any hub user with the *publisher* role | Pushes your branch to the hub, then asks the hub to publish it as the next checkpoint. Prints the checkpoint number, the GitHub commit and its URL. |
| `hx checkpoint -m "message" --tag v0.1.0` | publisher | Same, and creates and pushes the tag (releases) |
| `hx checkpoint --dry-run` | anyone | What would be published: the changes since the last checkpoint |
| `hx checkpoint list` / `show N` | anyone | The checkpoint timeline, with GitHub links, and any drift waiting to be merged |
| `hx checkpoint config --url … [--branch main] [--full]` | without a hub | Where this machine publishes (by default the git remote `origin` and the current branch) |
| `hxhub mirror add acme/app --url https://github.com/acme/app.git [--branch main] [--token-file F \| --ssh-key K] [--full] [--auto daily]` | hub admin | Connects a hub repository to a GitHub repository (deploy key, or fine-grained token with *contents: write* on that one repository) |
| `hxhub mirror keygen acme/app` / `test acme/app` | hub admin | Make an SSH deploy key and print the public half to register; check access (§8) |
| `hxhub mirror webhook acme/app [--rotate]` | hub admin | Print the webhook URL path (`/hooks/acme/app`) and secret to enter on GitHub/GitLab, so the hub reacts at once instead of at the next poll (§5) |
| `hxhub mirror api-token acme/app FILE` | hub admin | A token for the GitHub/GitLab API, so the hub can comment on and close the pull/merge requests it published (§5) |
| `hxhub mirror restore acme/app` | hub admin | Rebuild an empty hub repository from the remote: the branch and the checkpoint record (§9) |
| `hxhub mirror set acme/app --auto daily` / `list` / `rm` | hub admin | Optional automatic checkpoint (`daily`, `hourly`, or `off`), published only when the branch moved |
| `hxhub user add NAME --publisher` / `hxhub user publisher NAME on\|off` | hub admin | Who may publish. Everyone else can still push, pull and preview. |

Studio has the same in **History › Checkpoints**: the timeline, a Preview and a Publish button, and a banner (and a ⚠ on the tab) while GitHub has work to merge.

In Studio: a **Checkpoints** timeline per branch, a **Publish checkpoint** button (with the dry-run summary), and a banner when GitHub has drifted (§5).

## 5. When GitHub changes on its own

Branch rules should stop direct pushes, but work still reaches GitHub another way: a pull request merged in the web UI, a Dependabot update, an edit in the browser.

1. The hub looks at the GitHub branch every 5 minutes (`HXHUB_MIRROR_POLL` seconds), right away when a webhook says something happened, and again before every checkpoint.
2. New commits not made by the hub are imported into the hub as branch `github/main`, with authors and messages kept.
3. Studio and `hx checkpoint list` say so, and a refused `hx checkpoint` prints the command: `hx merge origin/github/main` (clients see the hub's branch under their remote's name; it is fetched for them).
4. Someone merges it, with the usual per-function merge, and pushes to the hub.
5. The next checkpoint's parent is the GitHub tip. That is a fast-forward for GitHub, so nothing is lost and nothing is forced.

Until it is merged, checkpoints for that branch are refused with that message. No force pushes, ever.

**Pull requests (GitHub) and merge requests (GitLab) from outsiders** are merged on the hub, not on the service:

1. The hub lists the open requests through the service's API (public repositories need no token) at every look, and imports each one's head as a hub branch: `github/pr/<n>` or `gitlab/mr/<n>` (clients see `origin/github/pr/<n>`). A request that gets new commits is imported again; one closed on the service has its branch removed (and `hx fetch` removes the client's copy).
2. `hx checkpoint list` and Studio show them with the command to merge each: `hx merge origin/github/pr/12`.
3. After the next checkpoint, every request whose head it contains was merged. With squashed history the service can't see that, so the hub comments on the request with the checkpoint (and its link) and closes it. That needs an API token: the HTTPS push token, or one given with `hxhub mirror api-token` (GitHub: *Pull requests: write*; GitLab: *api* scope). Without one, the request is marked "published in #n: close it by hand".

A request merged on the service directly arrives as drift like any other outside commit.

**Webhooks** (`hxhub mirror webhook acme/app`) make the hub react within seconds to pushes and requests. The endpoint `/hooks/<org>/<repo>` takes no hub token; each delivery must prove it knows the mirror's secret: GitHub's `X-Hub-Signature-256` HMAC of the body, checked in constant time, or GitLab's `X-Gitlab-Token`. A valid delivery only makes the hub look sooner; it never publishes or changes anything by itself. Polling continues as a fallback. The hub must be reachable from the service over HTTPS.

**Automatic checkpoints** (`hxhub mirror set acme/app --auto hourly|daily`) publish "Automatic checkpoint" when the branch moved since the last checkpoint and that one is at least an hour (a day) old.

## 6. Without a hub (one person, like this repository today)

This repository currently has **no hub remote** (`hx remote list` → none). GitHub is a plain git remote, and publishing has been done by hand with `hx git export` followed by `git push`.

`hx checkpoint` works the same without a hub. The local machine is then the single writer, and the same rules apply: numbered, append-only, fast-forward only, a lock file against two publishes at once, and drift imported as `github/main`. The checkpoint record lives in `.hacx/checkpoints/github.json`. If hacx follows a git repository in the project folder, checkpoints are built in it (so `git pull` brings them in and hacx maps them back to the changes they came from); otherwise in a private bare repository under `.hacx/checkpoints/`.

When a hub takes over later, its record starts again at 1. On its first publish it imports the existing GitHub tip as `github/main` (its files equal what was last published, so merging it changes nothing), and from then on it continues on top of it.

## 7. GitHub and GitLab

Everything above works the same with GitLab (gitlab.com or self-hosted). The URL decides the service: github.com, gitlab.com and hosts named like `gitlab.example.com` are recognized. For a self-hosted GitLab under another name, pass `--forge gitlab` (on `hxhub mirror add` or `hx checkpoint config`). The service decides two things:

- **Links:** `https://<host>/<owner>/<repo>/commit/<sha>` on GitHub, `https://<host>/<group>/<subgroups…>/<repo>/-/commit/<sha>` on GitLab. Each checkpoint stores its link.
- **Tokens over HTTPS:** sent as user `x-access-token` (GitHub) or `oauth2` (GitLab project, group and personal access tokens). GitLab *deploy tokens* have their own user name: `--token-user gitlab+deploy-token-123`.

Protect the published branch on either service: on GitHub a ruleset, on GitLab *Settings › Repository › Protected branches* with "Allowed to push" set to the hub's deploy key only and force push off.

## 8. Credentials and security

**SSH deploy keys are the recommended credential.** They give write access to one repository and nothing else, and they never expire silently.

```
hxhub mirror add acme/app --url git@gitlab.com:acme/app.git
hxhub mirror keygen acme/app     # prints the public key to register
hxhub mirror test acme/app       # checks access and pins the host key
```

Register the printed key on the repository with write access (GitHub: *Settings › Deploy keys*, tick "Allow write access"; GitLab: *Settings › Repository › Deploy keys*, tick "Grant write permissions"). An existing key works too: `--ssh-key path/to/key`.

What the hub does to keep credentials safe:

- **Stored on the hub only**, in `<hub data>/mirrors/<org>/<repo>/` (`deploy_key`, or `token`), readable by the hub's user only (mode 600 on Unix; on Windows inherited permissions are removed and only the owner keeps access). Keys given with `--ssh-key` must already be private on Unix, or they are refused.
- **Never on a command line or in a log:** tokens reach git as an HTTP header through environment variables, the key path through `GIT_SSH_COMMAND`. Anything credential-like that git echoes back (user info in URLs) is replaced by `***` in errors.
- **Host keys are pinned per mirror** in `known_hosts` beside the key: recorded on first contact, after which a changed server key stops publishing instead of talking to an impostor. To pin up front, give the service's published keys with `--known-hosts FILE`.
- **Unattended and non-interactive:** ssh runs with `BatchMode=yes` and `IdentitiesOnly=yes` (only the mirror's key is offered), git with prompts off, so a missing credential fails at once instead of hanging.
- **Unsafe remote URLs are refused:** git's command-running `ext::` and other `helper::` transports, URLs starting with `-`, plain `http://` (except localhost), and URLs with a user name or token written into them.
- **Roles:** only hub users with the publisher right may publish (`hxhub user publisher NAME on`); everyone else can preview. Clients check this before pushing anything.

Without a hub, `hx checkpoint` uses your own git setup (ssh agent, credential helper). `hx checkpoint config --ssh-key K` publishes with a specific key, and `HX_CHECKPOINT_TOKEN` (with `HX_CHECKPOINT_TOKEN_USER` for GitLab deploy tokens) supplies an HTTPS token for one run without storing it.

## 9. Status

Implemented (December 2026):

| Part | Where |
|---|---|
| Checkpoint export (squashed or full), record book, lock, drift detection and import, tags, GitHub/GitLab links and tokens, SSH options, URL checks, redaction | `crates/hx-git/src/checkpoint.rs` |
| Choosing hub or local publishing, local previews, client side of the hub API | `crates/hx-remote/src/checkpoint.rs` |
| `hx checkpoint` and its `list`, `show`, `config` | `crates/hx-cli/src/checkpoint.rs` |
| Mirrors, deploy-key generation, host-key pinning, `mirror test`, webhooks, pull/merge requests, restore, publisher role, `GET /api/checkpoints`, `POST /api/checkpoint`, the watcher and automatic checkpoints | `crates/hx-hub/src/mirror.rs` |
| History › Checkpoints in Studio (through hxd's `/api/checkpoint(s)`) | `studio/src/components/CheckpointsView.tsx` |

Tests: `crates/hx-git/tests/checkpoint.rs` (append-only history, nothing new, tags, a direct push to the remote being detected and merged rather than overwritten, the publish lock, adopting a branch already exported in full, full-history mode), unit tests for links, URL checks, redaction, webhook signatures, API endpoints and when automatic checkpoints are due. End to end (by hand, against a stand-in API with `HXHUB_API_BASE`): GitHub pull requests and GitLab merge requests imported through a webhook, merged, published, commented on and closed; marked when there is no token; removed when closed elsewhere; automatic checkpoints; restoring a hub.

**Rebuilding a hub from the remote:** `hxhub mirror add` on a new hub, then `hxhub mirror restore`. It imports the published branch and recovers the checkpoint record from the commits' `Hacx-Checkpoint` trailers, so numbering continues. With squashed history the hub gets one change per checkpoint (the work in between was never published); with full history it gets every change, but checkpoint numbers restart at 1 since full-history commits carry no checkpoint trailer. Tags are not recovered into the record.

Testing knobs: `HXHUB_MIRROR_POLL` (seconds between looks), `HXHUB_AUTO_EVERY` (seconds, instead of hourly/daily), `HXHUB_API_BASE` (a stand-in for the GitHub/GitLab API).
