//! Checkpoints end to end against a bare git repository standing in for
//! GitHub: first publish, nothing new, append-only history, a direct push to
//! the remote (drift) and its merge, tags, and the publish lock.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use hx_core::tree::{self, FileEntry};
use hx_core::{Change, ObjectId, ObjectKind, Repo};
use hx_git::checkpoint::{self, Auth, History, Outcome, Publish, Target};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A hacx change on `branch` with these files, after `parents`.
fn change(repo: &Repo, parents: Vec<ObjectId>, files: &[(&str, &str)], msg: &str, ts: i64) -> ObjectId {
    let mut flat = BTreeMap::new();
    for (p, text) in files {
        let id = repo.put(ObjectKind::Blob, text.as_bytes()).unwrap();
        flat.insert(p.to_string(), FileEntry { id, exec: false });
    }
    let tree = tree::write_flat(repo, &flat).unwrap();
    let c = Change {
        change_id: hx_core::change::new_change_id(),
        parents,
        tree,
        author: "Ada <ada@example.com>".into(),
        timestamp: ts,
        tz_offset: 0,
        message: format!("{msg}\n"),
        intent: None,
        marks: Vec::new(),
    };
    let id = c.store(repo).unwrap();
    repo.write_branch("main", id).unwrap();
    id
}

fn publish(repo: &Repo, mirror: &Path, msg: &str, tag: Option<&str>) -> Outcome {
    let opts = Publish { name: "github", message: msg, tag, by: "Hub <hub@example.com>", dry_run: false };
    checkpoint::publish(repo, mirror, &opts, &Auth::default()).unwrap()
}

#[test]
fn checkpoints_are_append_only_and_drift_is_merged_not_overwritten() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("github.git");
    std::fs::create_dir_all(&remote).unwrap();
    git(&remote, &["init", "-q", "--bare", "-b", "main"]);
    let work = tmp.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    let repo = Repo::init(&work).unwrap();
    let mirror = tmp.path().join("mirror.git");
    let url = remote.display().to_string();
    checkpoint::configure(&repo, "github", Target { url: url.clone(), branch: "main".into(), source: "main".into(), history: History::Squash, ..Default::default() }).unwrap();

    // Three changes, one checkpoint: GitHub gets a single commit.
    let a = change(&repo, vec![], &[("a.txt", "one\n")], "first", 100);
    let b = change(&repo, vec![a], &[("a.txt", "one\n"), ("b.txt", "two\n")], "second", 200);
    let c1 = change(&repo, vec![b], &[("a.txt", "uno\n"), ("b.txt", "two\n")], "third", 300);
    let Outcome::Published { record: r1, .. } = publish(&repo, &mirror, "the start", None) else { panic!("not published") };
    assert_eq!((r1.n, r1.changes, r1.change), (1, 3, c1));
    assert_eq!(git(&remote, &["rev-list", "--count", "main"]), "1");
    assert_eq!(git(&remote, &["show", "main:a.txt"]), "uno");
    let msg = git(&remote, &["log", "-1", "--format=%B", "main"]);
    assert!(msg.starts_with("Checkpoint 1: the start"), "{msg}");
    assert!(msg.contains("- third (Ada)") && msg.contains("Hacx-Checkpoint: 1"), "{msg}");

    // Nothing new: nothing pushed.
    assert!(matches!(publish(&repo, &mirror, "again", None), Outcome::NothingNew { .. }));

    // The next checkpoint sits on the previous one.
    change(&repo, vec![c1], &[("a.txt", "uno\n"), ("b.txt", "dos\n")], "fourth", 400);
    let Outcome::Published { record: r2, .. } = publish(&repo, &mirror, "more", Some("v0.1.0")) else { panic!("not published") };
    assert_eq!((r2.n, r2.changes, r2.parent.as_deref()), (2, 1, Some(r1.sha.as_str())));
    assert_eq!(git(&remote, &["rev-parse", "main~1"]), r1.sha);
    assert_eq!(git(&remote, &["rev-parse", "v0.1.0^{commit}"]), r2.sha);

    // Someone commits on GitHub directly.
    let clone = tmp.path().join("clone");
    git(tmp.path(), &["clone", "-q", &url, clone.to_str().unwrap()]);
    git(&clone, &["config", "user.name", "Web"]);
    git(&clone, &["config", "user.email", "web@example.com"]);
    std::fs::write(clone.join("c.txt"), "from github\n").unwrap();
    git(&clone, &["add", "c.txt"]);
    git(&clone, &["commit", "-q", "-m", "fixed on github"]);
    git(&clone, &["push", "-q", "origin", "main"]);
    let foreign = git(&clone, &["rev-parse", "HEAD"]);

    // Meanwhile hacx moved on: publishing stops and brings that work in.
    let d = change(&repo, vec![repo.read_branch("main").unwrap().unwrap()], &[("a.txt", "eins\n"), ("b.txt", "dos\n")], "fifth", 500);
    let Outcome::Drift { branch, tip, imported } = publish(&repo, &mirror, "blocked", None) else { panic!("drift not detected") };
    assert_eq!((branch.as_str(), imported), ("github/main", 1));
    assert_eq!(repo.read_branch("github/main").unwrap(), Some(tip));
    assert_eq!(git(&remote, &["rev-parse", "main"]), foreign, "nothing was overwritten");

    // Merged in hacx, the next checkpoint is a fast-forward on top of it.
    change(&repo, vec![d, tip], &[("a.txt", "eins\n"), ("b.txt", "dos\n"), ("c.txt", "from github\n")], "merge github", 600);
    let Outcome::Published { record: r3, .. } = publish(&repo, &mirror, "with the github fix", None) else { panic!("not published") };
    assert_eq!((r3.n, r3.parent.as_deref()), (3, Some(foreign.as_str())));
    assert_eq!(git(&remote, &["rev-parse", "main~1"]), foreign);
    assert_eq!(git(&remote, &["show", "main:c.txt"]), "from github");

    // The book has all three, in order.
    let book = checkpoint::load(&repo, "github").unwrap().unwrap();
    assert_eq!(book.records.iter().map(|r| r.n).collect::<Vec<_>>(), vec![1, 2, 3]);
    assert_eq!(book.records[1].tag.as_deref(), Some("v0.1.0"));
}

#[test]
fn a_second_publish_waits_for_the_first() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = Repo::init(tmp.path().join("w")).unwrap();
    checkpoint::configure(&repo, "github", Target { url: "unused".into(), branch: "main".into(), source: "main".into(), history: History::Squash, ..Default::default() }).unwrap();
    change(&repo, vec![], &[("a", "1\n")], "x", 1);
    std::fs::write(repo.hacx_dir().join("checkpoints").join("github.lock"), "123").unwrap();
    let opts = Publish { name: "github", message: "m", tag: None, by: "A <a@b>", dry_run: false };
    let err = checkpoint::publish(&repo, &tmp.path().join("m.git"), &opts, &Auth::default()).unwrap_err();
    assert!(format!("{err:#}").contains("being published right now"), "{err:#}");
}

#[test]
fn an_existing_branch_with_known_history_is_adopted() {
    // A repository already pushed to GitHub with its full history (as with
    // `hx git export` + `git push`): the first checkpoint goes on top.
    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("github.git");
    std::fs::create_dir_all(&remote).unwrap();
    git(&remote, &["init", "-q", "--bare", "-b", "main"]);
    let repo = Repo::init(tmp.path().join("w")).unwrap();
    let mirror = tmp.path().join("mirror.git");
    let a = change(&repo, vec![], &[("a", "1\n")], "old work", 1);
    let exported = hx_git::export(&repo, &mirror, a, "main").unwrap().tip;
    git(&mirror, &["push", "-q", remote.to_str().unwrap(), "main"]);
    change(&repo, vec![a], &[("a", "2\n")], "new work", 2);
    checkpoint::configure(&repo, "github", Target { url: remote.display().to_string(), branch: "main".into(), source: "main".into(), history: History::Squash, ..Default::default() }).unwrap();
    let Outcome::Published { record, .. } = publish(&repo, &mirror, "first checkpoint", None) else { panic!("not published") };
    assert_eq!((record.n, record.changes, record.parent.as_deref()), (1, 1, Some(exported.as_str())));
}

#[test]
fn full_history_publishes_every_change() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("github.git");
    std::fs::create_dir_all(&remote).unwrap();
    git(&remote, &["init", "-q", "--bare", "-b", "main"]);
    let repo = Repo::init(tmp.path().join("w")).unwrap();
    let mirror = tmp.path().join("mirror.git");
    checkpoint::configure(&repo, "github", Target { url: remote.display().to_string(), branch: "main".into(), source: "main".into(), history: History::Full, ..Default::default() }).unwrap();
    let a = change(&repo, vec![], &[("a", "1\n")], "one", 1);
    let b = change(&repo, vec![a], &[("a", "2\n")], "two", 2);
    let Outcome::Published { record: r1, .. } = publish(&repo, &mirror, "first", None) else { panic!("not published") };
    assert_eq!(git(&remote, &["rev-list", "--count", "main"]), "2");
    assert_eq!(git(&remote, &["log", "-1", "--format=%s", "main"]), "two");
    change(&repo, vec![b], &[("a", "3\n")], "three", 3);
    let Outcome::Published { record: r2, .. } = publish(&repo, &mirror, "second", None) else { panic!("not published") };
    assert_eq!(git(&remote, &["rev-list", "--count", "main"]), "3");
    assert_eq!(r2.parent.as_deref(), Some(r1.sha.as_str()));
}
