//! Talking to web services. Every request goes through one shared HTTP client, so connections
//! to a host (and their TLS handshakes) are reused from one request to the next.

use anyhow::{bail, Result};
use serde_json::Value;
use std::sync::LazyLock;
use std::time::Duration;

/// Playr introduces itself as a browser: YouTube Music and some image hosts expect one.
const BROWSER_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

static AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .http_status_as_error(false)
        .user_agent(BROWSER_UA)
        .build()
        .into()
});

/// The shared client: 30 s per request, and HTTP error statuses come back as answers (check
/// `status()`), not as errors.
pub fn agent() -> ureq::Agent {
    AGENT.clone()
}

/// GETs a JSON answer (up to 8 MB). `user_agent` replaces the browser's for services that ask
/// clients to name themselves (MusicBrainz, LRCLIB).
pub fn get_json(url: &str, query: &[(&str, &str)], user_agent: Option<&str>) -> Result<Value> {
    let mut req = agent().get(url);
    if let Some(ua) = user_agent {
        req = req.header("User-Agent", ua);
    }
    for (k, v) in query {
        req = req.query(*k, *v);
    }
    let mut resp = req.call()?;
    if !resp.status().is_success() {
        bail!("HTTP {}", resp.status().as_u16());
    }
    Ok(resp.body_mut().with_config().limit(8 * 1024 * 1024).read_json()?)
}

/// GETs a file (a picture, mostly) of at most `limit` bytes.
pub fn get_bytes(url: &str, limit: u64) -> Result<Vec<u8>> {
    let mut resp = agent().get(url).call()?;
    if !resp.status().is_success() {
        bail!("HTTP {}", resp.status().as_u16());
    }
    Ok(resp.body_mut().with_config().limit(limit).read_to_vec()?)
}
