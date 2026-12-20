//! The single door for outbound HTTP.
//!
//! * [`NetGate::for_run`] is used by the pipeline. In local-only mode it lets
//!   through loopback addresses and nothing else.
//! * [`NetGate::for_download`] is used by the model manager, outside a run and
//!   only after the user approved the file. It reaches the registry's hosts only.

use std::{collections::BTreeMap, net::SocketAddr, sync::Mutex, time::Duration};

use reqwest::{redirect, Client, Response};
use serde_json::Value;
use url::{Host, Url};

use crate::{BackendError, Result};

/// Hosts (and their subdomains) the downloader may contact, redirects included.
pub const DOWNLOAD_HOSTS: &[&str] = &["huggingface.co", "hf.co", "github.com", "githubusercontent.com"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    LocalOnly,
    AllowRemote,
    Download,
}

pub struct NetGate {
    policy: Policy,
    local: Client,
    remote: Client,
    sent: Mutex<BTreeMap<String, u64>>,
}

pub fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        Some(Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        None => false,
    }
}

fn is_download_host(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host_str().is_some_and(|h| {
            DOWNLOAD_HOSTS.iter().any(|d| h == *d || h.strip_suffix(d).is_some_and(|p| p.ends_with('.')))
        })
}

pub fn host_label(url: &Url) -> String {
    match (url.host_str(), url.port()) {
        (Some(h), Some(p)) => format!("{h}:{p}"),
        (Some(h), None) => h.to_string(),
        _ => "unknown host".into(),
    }
}

impl NetGate {
    pub fn for_run(local_only: bool) -> Self {
        Self::new(if local_only { Policy::LocalOnly } else { Policy::AllowRemote })
    }

    pub fn for_download() -> Self {
        Self::new(Policy::Download)
    }

    fn new(policy: Policy) -> Self {
        let base = || Client::builder().connect_timeout(Duration::from_secs(15)).user_agent("manga-translator");
        // Loopback traffic must never be handed to a system proxy, and
        // `localhost` must not be resolved through DNS.
        let local = base()
            .no_proxy()
            .redirect(redirect::Policy::none())
            .resolve_to_addrs("localhost", &[SocketAddr::from(([127, 0, 0, 1], 0))])
            .build()
            .expect("HTTP client");
        let redirects = if policy == Policy::Download {
            redirect::Policy::custom(|a| {
                if a.previous().len() > 8 {
                    a.error("too many redirects")
                } else if is_download_host(a.url()) {
                    a.follow()
                } else {
                    a.error("redirected to a host that is not on the download list")
                }
            })
        } else {
            // A redirect could carry the request, and the key, to another host.
            redirect::Policy::none()
        };
        let remote = base().redirect(redirects).build().expect("HTTP client");
        Self { policy, local, remote, sent: Mutex::default() }
    }

    pub fn policy(&self) -> Policy {
        self.policy
    }

    /// Returns an error if this gate does not allow `url`.
    pub fn check(&self, url: &Url, carries_key: bool) -> Result<()> {
        if !matches!(url.scheme(), "http" | "https") {
            return Err(BackendError::Blocked(format!("unsupported address {url}")));
        }
        if self.policy == Policy::Download {
            return is_download_host(url)
                .then_some(())
                .ok_or_else(|| BackendError::Blocked(format!("{} is not a model download host", host_label(url))));
        }
        if is_loopback(url) {
            return Ok(());
        }
        if self.policy == Policy::LocalOnly {
            return Err(BackendError::Blocked(format!("{} is not on this machine", host_label(url))));
        }
        if carries_key && url.scheme() == "http" {
            return Err(BackendError::Blocked(format!(
                "refusing to send an API key to {} without HTTPS",
                host_label(url)
            )));
        }
        Ok(())
    }

    fn client(&self, url: &Url) -> &Client {
        if is_loopback(url) { &self.local } else { &self.remote }
    }

    pub async fn post_json(
        &self,
        url: &Url,
        headers: &[(&str, &str)],
        body: &Value,
        timeout: Duration,
    ) -> Result<(u16, Option<Duration>, String)> {
        let host = host_label(url);
        self.check(url, !headers.is_empty())?;
        let bytes = serde_json::to_vec(body).map_err(|e| BackendError::Other(e.to_string()))?;
        // Counted before sending: a failed request may still have left the machine.
        *self.sent.lock().unwrap().entry(host.clone()).or_default() += bytes.len() as u64;
        let mut req =
            self.client(url).post(url.clone()).timeout(timeout).header("content-type", "application/json").body(bytes);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let conn = |e: reqwest::Error| BackendError::Connect { host: host.clone(), cause: describe(&e) };
        let res = req.send().await.map_err(conn)?;
        let status = res.status().as_u16();
        let retry_after =
            res.headers().get("retry-after").and_then(|v| v.to_str().ok()?.parse().ok()).map(Duration::from_secs);
        Ok((status, retry_after, res.text().await.map_err(conn)?))
    }

    pub async fn get(&self, url: &Url, timeout: Option<Duration>) -> Result<Response> {
        self.check(url, false)?;
        let mut req = self.client(url).get(url.clone());
        if let Some(t) = timeout {
            req = req.timeout(t);
        }
        req.send().await.map_err(|e| BackendError::Connect { host: host_label(url), cause: describe(&e) })
    }

    /// Hosts contacted and request bytes sent so far, for `run.egress`.
    pub fn egress(&self) -> BTreeMap<String, u64> {
        self.sent.lock().unwrap().clone()
    }
}

/// reqwest hides the useful part ("connection refused") in the source chain.
fn describe(e: &reqwest::Error) -> String {
    let mut s: &dyn std::error::Error = e;
    while let Some(n) = s.source() {
        s = n;
    }
    s.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn local_only_allows_loopback_and_nothing_else() {
        let g = NetGate::for_run(true);
        for ok in ["http://127.0.0.1:8080/v1", "http://localhost:11434", "http://[::1]:1234/"] {
            assert!(g.check(&u(ok), false).is_ok(), "{ok}");
        }
        for bad in [
            "https://api.anthropic.com/v1/messages",
            "http://192.168.1.5:11434",
            "http://localhost.evil.com",
            "http://127.0.0.1.evil.com",
            "http://127.0.0.1@evil.com/",
            "http://0.0.0.0:80",
            "file:///etc/passwd",
        ] {
            assert!(g.check(&u(bad), false).is_err(), "{bad}");
        }
    }

    #[test]
    fn keys_need_https_when_remote() {
        let g = NetGate::for_run(false);
        assert!(g.check(&u("http://192.168.1.5:8000"), true).is_err());
        assert!(g.check(&u("http://192.168.1.5:8000"), false).is_ok());
        assert!(g.check(&u("https://api.openai.com"), true).is_ok());
    }

    #[test]
    fn downloads_reach_only_registry_hosts() {
        let g = NetGate::for_download();
        assert!(g.check(&u("https://huggingface.co/a/b"), false).is_ok());
        assert!(g.check(&u("https://cas-bridge.xethub.hf.co/x"), false).is_ok());
        for bad in ["http://huggingface.co/a", "https://evilhuggingface.co/a", "https://example.com", "http://127.0.0.1"] {
            assert!(g.check(&u(bad), false).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn blocked_requests_send_nothing() {
        let g = NetGate::for_run(true);
        let r = g.post_json(&u("https://example.com"), &[], &Value::Null, Duration::from_secs(1)).await;
        assert!(matches!(r, Err(BackendError::Blocked(_))));
        assert!(g.egress().is_empty());
    }
}
