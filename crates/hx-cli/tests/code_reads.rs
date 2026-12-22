use std::{fs, path::Path, process::Command};

fn run(dir: &Path, args: &[&str], cap: &str, success: bool) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_hx"))
        .current_dir(dir)
        .env("HX_SESSION", "code-read-test")
        .env("HX_MAX_OUTPUT", cap)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(out.status.success(), success, "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    run(dir.path(), &["init", "."], "0", true);
    let body = format!("    // {}\n", "x".repeat(115)).repeat(140);
    let text = format!("fn first() {{\n{body}}}\nfn second() {{\n{body}}}\n");
    fs::write(dir.path().join("sample.rs"), text).unwrap();
    dir
}

#[test]
fn deferred_definition_is_available_on_retry() {
    let dir = fixture();
    let get = |args: &[&str]| run(dir.path(), args, "28000", true);
    let args = ["code", "sample.rs::first", "sample.rs::second"];
    let both = get(&args);
    assert!(both.contains("fn first()") && !both.contains("fn second()"));
    let retry = get(&args);
    assert!(!retry.contains("fn first()") && retry.contains("fn second()"));
    assert!(!get(&["code", "sample.rs::second"]).contains("fn second()"));
    assert!(get(&["code", "--again", "sample.rs::second"]).contains("fn second()"));
}

#[test]
fn stats_preserve_json_and_report_deferred_text() {
    let dir = fixture();
    for (extra, expected) in [("--stats", "delivered=1 deferred=1"), ("--json", "delivered=2 deferred=0")] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_hx"));
        cmd.current_dir(dir.path()).env("HX_SESSION", extra).env("HX_MAX_OUTPUT", "28000")
            .args(["code", "--stats", "sample.rs::first", "sample.rs::second"]);
        if extra == "--json" {
            cmd.arg(extra);
        }
        let output = cmd.output().unwrap();
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains(expected));
        if extra == "--json" {
            let items: Vec<serde_json::Value> = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(items.len(), 2);
        }
    }
}

#[test]
fn clipped_and_duplicated_targets_are_not_lost() {
    let dir = fixture();
    let args = ["code", "sample.rs::first", "sample.rs::first"];
    let clipped = run(dir.path(), &args, "160", true);
    assert!(clipped.contains("left out"));
    assert!(clipped.contains("Continue with sample.rs:2-101"), "{clipped}");
    let full = run(dir.path(), &args, "0", true);
    assert_eq!(full.matches("fn first()").count(), 1);
    assert!(full.contains("142 }"));
}

#[test]
fn line_range_is_one_based_bounded_and_independent() {
    let dir = fixture();
    let file = dir.path().join("notes.txt");
    fs::write(&file, "one\r\ntwo\r\nthree\r\nfour").unwrap();
    let get = |args: &[&str]| run(dir.path(), args, "0", true);
    let args = ["code", "notes.txt:2-3"];
    assert!(get(&args).ends_with("2 two\n3 three\n"));
    assert!(get(&args).contains("already shown"));
    assert!(get(&["code", "notes.txt:3-8"]).ends_with("3 three\n4 four\n"));
    fs::write(file, "one\ntwo\nchanged\nfour").unwrap();
    assert!(get(&args).contains("3 changed"));
    let limited = get(&["code", "--max-lines", "1", "notes.txt:1-3"]);
    assert!(limited.contains("1 one") && !limited.contains("2 two"));
    assert!(limited.contains("Continue with notes.txt:2-3"));
    for invalid in ["notes.txt:0-1", "notes.txt:4-2", "notes.txt:5-7"] {
        run(dir.path(), &["code", invalid], "0", false);
    }
}
