//! A notice on the terminal when a newer hacx is released.
//!
//! At most once a day hx asks GitHub for the latest release. It asks from a
//! detached `hx __update-check` process, so no command ever waits on the
//! network, and keeps the answer in `~/.hacx/update-check.json`. A command
//! run on a terminal then says so (on stderr, after its own output), at most
//! once a day. Never for `--json`, `hx mcp`, pipes, scripts or CI;
//! `HX_NO_UPDATE_CHECK=1` turns it off. Offline, or where GitHub is
//! blocked, nothing shows.

use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const REPO: &str = "feslean/hacx";
const CURRENT: &str = env!("CARGO_PKG_VERSION");
const DAY: u64 = 86_400;
/// The hidden subcommand the background check runs as.
pub const CHECK_ARG: &str = "__update-check";

#[derive(Serialize, Deserialize, Default)]
struct Seen {
    /// When GitHub was last asked (or a check started), in Unix seconds.
    #[serde(default)]
    checked: u64,
    /// The latest released version it named.
    #[serde(default)]
    latest: Option<String>,
    /// When the notice was last shown.
    #[serde(default)]
    told: u64,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn file() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    Some(PathBuf::from(home).join(".hacx").join("update-check.json"))
}

fn load() -> Seen {
    file().and_then(|f| std::fs::read(f).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save(s: &Seen) {
    if let Some(f) = file() {
        let _ = f.parent().map(std::fs::create_dir_all);
        let _ = serde_json::to_vec_pretty(s).map(|b| std::fs::write(f, b));
    }
}

fn turned_off() -> bool {
    let set = |k: &str| std::env::var(k).is_ok_and(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false"));
    set("HX_NO_UPDATE_CHECK") || set("CI")
}

/// `1.2.3` (or `v1.2.3`) as numbers; pre-releases (`1.2.3-rc1`) are skipped.
fn parse(v: &str) -> Option<Vec<u64>> {
    let v = v.trim().trim_start_matches('v');
    if v.contains(['-', '+']) {
        return None;
    }
    v.split('.').map(|p| p.parse().ok()).collect()
}

fn newer(latest: &str, current: &str) -> bool {
    matches!((parse(latest), parse(current)), (Some(l), Some(c)) if l > c)
}

/// After a command: show the notice when it's due, and start a check when
/// the last one is a day old.
pub fn after_command(json: bool, mcp: bool) {
    if json || mcp || turned_off() || !std::io::stderr().is_terminal() {
        return;
    }
    let t = now();
    let mut seen = load();
    let mut changed = false;
    if let Some(latest) = seen.latest.clone()
        && newer(&latest, CURRENT)
        && t.saturating_sub(seen.told) >= DAY
    {
        eprintln!("\nhx {latest} is available (you have {CURRENT}): https://github.com/{REPO}/releases/latest");
        eprintln!("  (HX_NO_UPDATE_CHECK=1 turns this notice off)");
        seen.told = t;
        changed = true;
    }
    if t.saturating_sub(seen.checked) >= DAY {
        // Claimed before starting, so a burst of commands starts one check.
        seen.checked = t;
        changed = true;
        start_check();
    }
    if changed {
        save(&seen);
    }
}

fn start_check() {
    let Ok(exe) = std::env::current_exe() else { return };
    let mut cmd = Command::new(exe);
    cmd.arg(CHECK_ARG).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let _ = cmd.spawn();
}

/// `hx __update-check`: ask GitHub and remember the answer.
pub fn check() {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(15))).build().into();
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let Ok(mut resp) = agent.get(&url).header("Accept", "application/vnd.github+json").header("User-Agent", &format!("hx/{CURRENT}")).call() else {
        return;
    };
    let Ok(body) = resp.body_mut().read_json::<serde_json::Value>() else { return };
    let Some(tag) = body.get("tag_name").and_then(|t| t.as_str()) else { return };
    let mut seen = load();
    seen.latest = Some(tag.trim_start_matches('v').to_string());
    seen.checked = now();
    save(&seen);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(newer("0.0.6", "0.0.5"));
        assert!(newer("v0.1.0", "0.0.9"));
        assert!(newer("0.0.10", "0.0.9"), "numbers, not text");
        assert!(!newer("0.0.5", "0.0.5"));
        assert!(!newer("0.0.4", "0.0.5"));
        assert!(!newer("0.0.6-rc1", "0.0.5"), "pre-releases are skipped");
        assert!(!newer("garbage", "0.0.5"));
    }
}
