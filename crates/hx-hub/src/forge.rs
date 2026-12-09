//! GitHub and GitLab from the hub: listing, commenting on and closing pull
//! (merge) requests through their REST APIs, and checking webhook signatures.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use hx_git::checkpoint::{Forge, split_url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// An open pull request (GitHub) or merge request (GitLab).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    /// GitHub PR number, or GitLab MR iid.
    pub n: u64,
    pub sha: String,
    pub title: String,
    pub author: String,
    pub url: String,
}

pub struct Api {
    forge: Forge,
    base: String,
    /// `owner/repo`, or the URL-encoded GitLab project path.
    project: String,
    token: Option<String>,
    agent: ureq::Agent,
}

impl Api {
    /// The API behind a remote URL; None for other servers.
    pub fn new(url: &str, forge: Forge, token: Option<String>) -> Option<Api> {
        // For trying the hub against a stand-in API: HXHUB_API_BASE replaces the
        // service's API address; the project is the URL's last two path parts.
        if let Ok(base) = std::env::var("HXHUB_API_BASE")
            && forge != Forge::Other
        {
            let parts: Vec<&str> = url.trim_end_matches('/').trim_end_matches(".git").rsplit(['/', '\\']).take(2).collect();
            let project = format!("{}/{}", parts.get(1)?, parts.first()?);
            let project = if forge == Forge::Gitlab { project.replace('/', "%2F") } else { project };
            let agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(30))).http_status_as_error(false).build().into();
            return Some(Api { forge, base: base.trim_end_matches('/').to_string(), project, token, agent });
        }
        let (host, path) = split_url(url)?;
        let project = path.trim_matches('/').trim_end_matches(".git").to_string();
        let base = match forge {
            Forge::Github if host == "github.com" => "https://api.github.com".to_string(),
            Forge::Github => format!("https://{host}/api/v3"),
            Forge::Gitlab => format!("https://{host}/api/v4"),
            Forge::Other => return None,
        };
        let project = match forge {
            Forge::Gitlab => project.replace('/', "%2F"),
            _ => project,
        };
        let agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(30))).http_status_as_error(false).build().into();
        Some(Api { forge, base, project, token, agent })
    }

    pub fn can_write(&self) -> bool {
        self.token.is_some()
    }

    /// What the service calls them, and the hub branch prefix for them.
    pub fn kind(&self) -> (&'static str, &'static str) {
        match self.forge {
            Forge::Gitlab => ("merge request", "mr"),
            _ => ("pull request", "pr"),
        }
    }

    /// The git ref holding request `n`'s head.
    pub fn head_ref(&self, n: u64) -> String {
        match self.forge {
            Forge::Gitlab => format!("refs/merge-requests/{n}/head"),
            _ => format!("refs/pull/{n}/head"),
        }
    }

    fn req(&self, path: &str) -> ureq::RequestBuilder<ureq::typestate::WithoutBody> {
        let url = format!("{}{path}", self.base);
        let mut r = self.agent.get(&url);
        r = r.header("User-Agent", "hxhub").header("Accept", "application/json");
        if let Some(t) = &self.token {
            r = r.header("Authorization", &format!("Bearer {t}"));
        }
        r
    }

    fn send(&self, method: &str, path: &str, body: Value) -> Result<Value> {
        let url = format!("{}{path}", self.base);
        let mut r = match method {
            "POST" => self.agent.post(&url),
            "PATCH" => self.agent.patch(&url),
            _ => self.agent.put(&url),
        };
        r = r.header("User-Agent", "hxhub").header("Accept", "application/json");
        if let Some(t) = &self.token {
            r = r.header("Authorization", &format!("Bearer {t}"));
        }
        let mut resp = r.send_json(body).with_context(|| format!("reaching {}", self.base))?;
        let status = resp.status().as_u16();
        let v: Value = resp.body_mut().read_json().unwrap_or(Value::Null);
        if status >= 300 {
            bail!("{} {path}: HTTP {status} {}", self.base, v["message"].as_str().unwrap_or(""));
        }
        Ok(v)
    }

    fn get(&self, path: &str) -> Result<Value> {
        let mut resp = self.req(path).call().with_context(|| format!("reaching {}", self.base))?;
        let status = resp.status().as_u16();
        let v: Value = resp.body_mut().with_config().limit(16 << 20).read_json().unwrap_or(Value::Null);
        if status >= 300 {
            bail!("{} {path}: HTTP {status} {}", self.base, v["message"].as_str().unwrap_or(""));
        }
        Ok(v)
    }

    /// Open requests, newest first (at most 100).
    pub fn open_requests(&self) -> Result<Vec<Request>> {
        let p = &self.project;
        let s = |v: &Value| v.as_str().unwrap_or("").to_string();
        Ok(match self.forge {
            Forge::Gitlab => self
                .get(&format!("/projects/{p}/merge_requests?state=opened&per_page=100&order_by=created_at"))?
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(|m| Request { n: m["iid"].as_u64().unwrap_or(0), sha: s(&m["sha"]), title: s(&m["title"]), author: s(&m["author"]["username"]), url: s(&m["web_url"]) })
                .collect::<Vec<_>>(),
            _ => self
                .get(&format!("/repos/{p}/pulls?state=open&per_page=100"))?
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(|m| Request { n: m["number"].as_u64().unwrap_or(0), sha: s(&m["head"]["sha"]), title: s(&m["title"]), author: s(&m["user"]["login"]), url: s(&m["html_url"]) })
                .collect::<Vec<_>>(),
        }
        .into_iter()
        .filter(|r| r.n > 0 && r.sha.len() >= 7)
        .collect())
    }

    /// Comment on request `n`, then close it.
    pub fn comment_and_close(&self, n: u64, comment: &str) -> Result<()> {
        let p = &self.project;
        match self.forge {
            Forge::Gitlab => {
                self.send("POST", &format!("/projects/{p}/merge_requests/{n}/notes"), json!({ "body": comment }))?;
                self.send("PUT", &format!("/projects/{p}/merge_requests/{n}"), json!({ "state_event": "close" }))?;
            }
            _ => {
                self.send("POST", &format!("/repos/{p}/issues/{n}/comments"), json!({ "body": comment }))?;
                self.send("PATCH", &format!("/repos/{p}/pulls/{n}"), json!({ "state": "closed" }))?;
            }
        }
        Ok(())
    }
}

// ---- webhooks ----------------------------------------------------------------

/// Equal without leaking where they differ through timing.
pub(crate) fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Whether a webhook delivery is genuine: GitHub signs the body with the
/// shared secret (`X-Hub-Signature-256: sha256=<hmac>`), GitLab sends the
/// secret itself (`X-Gitlab-Token`).
pub fn verify(secret: &str, github_signature: Option<&str>, gitlab_token: Option<&str>, body: &[u8]) -> bool {
    if secret.is_empty() {
        return false;
    }
    if let Some(sig) = github_signature {
        let Some(hex) = sig.strip_prefix("sha256=") else { return false };
        let Some(given) = decode_hex(hex) else { return false };
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, secret.as_bytes());
        return ring::hmac::verify(&key, body, &given).is_ok();
    }
    if let Some(t) = gitlab_token {
        return same(t.as_bytes(), secret.as_bytes());
    }
    false
}

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sign(secret: &str, body: &[u8]) -> String {
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, secret.as_bytes());
        let tag = ring::hmac::sign(&key, body);
        format!("sha256={}", tag.as_ref().iter().map(|b| format!("{b:02x}")).collect::<String>())
    }

    #[test]
    fn github_signatures() {
        let body = br#"{"ref":"refs/heads/main"}"#;
        assert!(verify("s3cret", Some(&sign("s3cret", body)), None, body));
        assert!(!verify("s3cret", Some(&sign("other", body)), None, body));
        assert!(!verify("s3cret", Some(&sign("s3cret", b"tampered")), None, body));
        assert!(!verify("s3cret", Some("sha1=abcd"), None, body));
        assert!(!verify("", Some(&sign("", body)), None, body));
    }

    #[test]
    fn gitlab_tokens() {
        assert!(verify("s3cret", None, Some("s3cret"), b"{}"));
        assert!(!verify("s3cret", None, Some("s3creT"), b"{}"));
        assert!(!verify("s3cret", None, None, b"{}"));
    }

    #[test]
    fn api_endpoints() {
        let gh = Api::new("git@github.com:acme/app.git", Forge::Github, None).unwrap();
        assert_eq!((gh.base.as_str(), gh.project.as_str()), ("https://api.github.com", "acme/app"));
        assert_eq!(gh.head_ref(7), "refs/pull/7/head");
        let ghe = Api::new("https://git.acme.io/acme/app.git", Forge::Github, None).unwrap();
        assert_eq!(ghe.base, "https://git.acme.io/api/v3");
        let gl = Api::new("https://gitlab.com/g/sub/app.git", Forge::Gitlab, None).unwrap();
        assert_eq!((gl.base.as_str(), gl.project.as_str()), ("https://gitlab.com/api/v4", "g%2Fsub%2Fapp"));
        assert_eq!(gl.head_ref(3), "refs/merge-requests/3/head");
        assert!(Api::new("https://git.acme.io/a/b.git", Forge::Other, None).is_none());
    }
}
