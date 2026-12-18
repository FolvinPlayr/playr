//! The official YouTube Data API, for the user's own account: linking it (OAuth in the browser,
//! with a Google Cloud client the user made), listing their playlists and Liked videos, and
//! creating playlists. Playr asks for no more than the "youtube" scope.
//!
//! Quota: each Google project gets 10,000 units a day. Reading costs 1 unit per 50 songs,
//! creating a playlist or adding one song to it costs 50 (so about 200 songs a day).

use crate::app_state::Core;
use crate::{db, youtube};
use anyhow::{anyhow, bail, Context, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

const API: &str = "https://www.googleapis.com/youtube/v3";
const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const REVOKE_URL: &str = "https://oauth2.googleapis.com/revoke";
const SCOPE: &str = "https://www.googleapis.com/auth/youtube";
const KV_KEY: &str = "youtube_account";

/// What's remembered about the link (in the database, on this computer only).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Account {
    client_id: String,
    client_secret: String,
    refresh_token: Option<String>,
    /// The YouTube channel's name, to show which account is linked.
    channel: Option<String>,
    /// The account's Liked videos playlist ("LL").
    likes_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountStatus {
    /// A Google Cloud client (ID + secret) has been given.
    pub has_client: bool,
    pub linked: bool,
    pub channel: Option<String>,
}

/// An error YouTube's API answered with, e.g. reason "quotaExceeded".
#[derive(Debug)]
pub struct ApiError {
    pub reason: String,
    pub message: String,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ApiError {}

/// True when YouTube refused because the project's daily quota is used up.
pub fn is_quota(e: &anyhow::Error) -> bool {
    e.downcast_ref::<ApiError>().is_some_and(|a| a.reason == "quotaExceeded")
}

static ACCESS: Mutex<Option<(String, Instant)>> = Mutex::new(None);

fn load(core: &Core) -> Account {
    db::kv_get(&core.db.lock(), KV_KEY).ok().flatten().and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default()
}

fn save(core: &Core, acc: &Account) -> Result<()> {
    db::kv_set(&core.db.lock(), KV_KEY, &serde_json::to_string(acc)?)
}

pub fn status(core: &Core) -> AccountStatus {
    let acc = load(core);
    AccountStatus {
        has_client: !acc.client_id.is_empty() && !acc.client_secret.is_empty(),
        linked: acc.refresh_token.is_some(),
        channel: acc.channel,
    }
}

pub fn linked(core: &Core) -> bool {
    load(core).refresh_token.is_some()
}

/// Takes the client file Google Cloud offers to download ("client_secret_….json").
pub fn set_client_file(core: &Core, path: &str) -> Result<()> {
    let text = std::fs::read_to_string(path).context("couldn't read the file")?;
    let v: Value = serde_json::from_str(&text).context("that isn't a Google client file")?;
    let c = v.get("installed").or_else(|| v.get("web")).unwrap_or(&v);
    let id = c["client_id"].as_str().unwrap_or_default();
    let secret = c["client_secret"].as_str().unwrap_or_default();
    if id.is_empty() || secret.is_empty() {
        bail!("that file has no client ID and secret — download the client's JSON from Google Cloud → Credentials");
    }
    if v.get("web").is_some() {
        bail!("that's a “Web application” client; make one of type “Desktop app” instead");
    }
    set_client(core, id, secret)
}

pub fn set_client(core: &Core, id: &str, secret: &str) -> Result<()> {
    let (id, secret) = (id.trim(), secret.trim());
    if !id.ends_with(".apps.googleusercontent.com") {
        bail!("a client ID ends with “.apps.googleusercontent.com”");
    }
    // A different client can't use the old link.
    let acc = Account { client_id: id.into(), client_secret: secret.into(), ..Default::default() };
    *ACCESS.lock() = None;
    save(core, &acc)
}

/// Forgets the link (and tells Google to drop it). The client stays, for linking again.
pub fn unlink(core: &Core) -> Result<()> {
    let mut acc = load(core);
    if let Some(token) = acc.refresh_token.take() {
        let _ = youtube::agent().post(REVOKE_URL).send_form([("token", token.as_str())]);
    }
    acc.channel = None;
    acc.likes_id = None;
    *ACCESS.lock() = None;
    save(core, &acc)
}

/// Removes the client as well.
pub fn forget_client(core: &Core) -> Result<()> {
    unlink(core)?;
    save(core, &Account::default())
}

// ---------------------------------------------------------------------------------------------
// Linking

/// Opens Google's consent page in the browser and waits (up to five minutes) for it to send
/// the user back to Playr. Returns the linked channel's name.
pub fn link(core: &Core) -> Result<String> {
    let mut acc = load(core);
    if acc.client_id.is_empty() {
        bail!("add your Google Cloud client first");
    }
    let listener = TcpListener::bind("127.0.0.1:0").context("couldn't open a local port for Google's answer")?;
    let redirect = format!("http://127.0.0.1:{}", listener.local_addr()?.port());
    let verifier = random_token(48);
    let challenge = base64url(&Sha256::digest(verifier.as_bytes()));
    let state = random_token(24);
    let url = format!(
        "{AUTH_URL}?client_id={}&redirect_uri={}&response_type=code&scope={}&code_challenge={challenge}&code_challenge_method=S256&state={state}&access_type=offline&prompt=consent",
        enc(&acc.client_id),
        enc(&redirect),
        enc(SCOPE),
    );
    opener::open_browser(&url).map_err(|e| anyhow!("couldn't open the browser: {e}"))?;
    let code = wait_for_code(&listener, &state, Duration::from_secs(300))?;

    let v = token_request(&[
        ("code", code.as_str()),
        ("client_id", acc.client_id.as_str()),
        ("client_secret", acc.client_secret.as_str()),
        ("redirect_uri", redirect.as_str()),
        ("grant_type", "authorization_code"),
        ("code_verifier", verifier.as_str()),
    ])?;
    let access = v["access_token"].as_str().context("Google sent no access token")?.to_string();
    let refresh = v["refresh_token"].as_str().context("Google sent no refresh token — try linking again")?.to_string();
    let expires = v["expires_in"].as_u64().unwrap_or(3600);
    *ACCESS.lock() = Some((access, Instant::now() + Duration::from_secs(expires.saturating_sub(60))));
    acc.refresh_token = Some(refresh);
    save(core, &acc)?;

    let me = api_get(core, "channels", &[("part", "snippet,contentDetails"), ("mine", "true")])?;
    let channel = &me["items"][0];
    acc.channel = Some(channel["snippet"]["title"].as_str().unwrap_or("your account").to_string());
    acc.likes_id = channel["contentDetails"]["relatedPlaylists"]["likes"].as_str().map(str::to_string);
    save(core, &acc)?;
    Ok(acc.channel.unwrap_or_default())
}

/// Serves the one request Google's consent page redirects the browser to, and takes the
/// code from it.
fn wait_for_code(listener: &TcpListener, state: &str, timeout: Duration) -> Result<String> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + timeout;
    loop {
        if Instant::now() > deadline {
            bail!("no answer from Google within five minutes — try linking again");
        }
        let mut stream = match listener.accept() {
            Ok((s, _)) => s,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut buf = [0u8; 8192];
        let n = stream.read(&mut buf).unwrap_or(0);
        let request = String::from_utf8_lossy(&buf[..n]);
        // Browsers sometimes open a spare connection and send nothing on it.
        let Some(target) = request.lines().next().and_then(|l| l.split(' ').nth(1)) else { continue };
        let query = parse_query(target.split_once('?').map_or("", |(_, q)| q));
        if query.get("state").map(String::as_str) != Some(state) {
            respond(&mut stream, "404 Not Found", "Nothing here.");
            continue;
        }
        if let Some(err) = query.get("error") {
            respond(&mut stream, "200 OK", "Playr wasn't linked. You can close this tab.");
            bail!(if err == "access_denied" { "you didn't allow Playr access".to_string() } else { format!("Google said: {err}") });
        }
        if let Some(code) = query.get("code") {
            respond(&mut stream, "200 OK", "Playr is linked to your YouTube account. You can close this tab.");
            return Ok(code.clone());
        }
        respond(&mut stream, "400 Bad Request", "Google's answer had no code.");
    }
}

fn respond(stream: &mut TcpStream, status: &str, text: &str) {
    let body = format!(
        "<!doctype html><meta charset=utf-8><title>Playr</title><body style=\"font:16px sans-serif;margin:3em;background:#16161c;color:#eee\"><h2>♫ Playr</h2><p>{text}</p>"
    );
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.flush();
}

fn token_request(form: &[(&str, &str)]) -> Result<Value> {
    let mut resp = youtube::agent().post(TOKEN_URL).send_form(form.iter().copied()).context("couldn't reach Google")?;
    let ok = resp.status().is_success();
    let v: Value = resp.body_mut().read_json().unwrap_or(Value::Null);
    if !ok {
        let err = v["error"].as_str().unwrap_or("unknown error");
        let desc = v["error_description"].as_str().unwrap_or("");
        return Err(ApiError { reason: err.to_string(), message: format!("Google refused: {err} {desc}").trim().to_string() }.into());
    }
    Ok(v)
}

/// A fresh access token, from the remembered refresh token.
fn access_token(core: &Core) -> Result<String> {
    if let Some((token, until)) = &*ACCESS.lock() {
        if Instant::now() < *until {
            return Ok(token.clone());
        }
    }
    let mut acc = load(core);
    let Some(refresh) = acc.refresh_token.clone() else {
        bail!("link your YouTube account first (Settings → YouTube account)");
    };
    let v = match token_request(&[
        ("client_id", acc.client_id.as_str()),
        ("client_secret", acc.client_secret.as_str()),
        ("refresh_token", refresh.as_str()),
        ("grant_type", "refresh_token"),
    ]) {
        Ok(v) => v,
        Err(e) if e.downcast_ref::<ApiError>().is_some_and(|a| a.reason == "invalid_grant") => {
            acc.refresh_token = None;
            let _ = save(core, &acc);
            bail!(
                "the link to your YouTube account has expired — link it again in Settings → YouTube account. \
                 (If this happens every week, set your Google Cloud app's publishing status to “In production”.)"
            );
        }
        Err(e) => return Err(e),
    };
    let token = v["access_token"].as_str().context("Google sent no access token")?.to_string();
    let expires = v["expires_in"].as_u64().unwrap_or(3600);
    *ACCESS.lock() = Some((token.clone(), Instant::now() + Duration::from_secs(expires.saturating_sub(60))));
    Ok(token)
}

// ---------------------------------------------------------------------------------------------
// Calling the API

fn api_call(core: &Core, method: &str, path: &str, query: &[(&str, &str)], body: Option<&Value>) -> Result<Value> {
    let token = access_token(core)?;
    let url = format!("{API}/{path}");
    let auth = format!("Bearer {token}");
    let mut resp = if method == "POST" {
        let mut req = youtube::agent().post(&url).header("Authorization", &auth);
        for (k, v) in query {
            req = req.query(*k, *v);
        }
        req.send_json(body.unwrap_or(&json!({})))
    } else {
        let mut req = youtube::agent().get(&url).header("Authorization", &auth);
        for (k, v) in query {
            req = req.query(*k, *v);
        }
        req.call()
    }
    .context("couldn't reach YouTube")?;
    let status = resp.status().as_u16();
    let v: Value = resp.body_mut().with_config().limit(16 * 1024 * 1024).read_json().unwrap_or(Value::Null);
    if !(200..300).contains(&status) {
        return Err(api_error(status, &v).into());
    }
    Ok(v)
}

fn api_get(core: &Core, path: &str, query: &[(&str, &str)]) -> Result<Value> {
    api_call(core, "GET", path, query, None)
}

fn api_post(core: &Core, path: &str, query: &[(&str, &str)], body: &Value) -> Result<Value> {
    api_call(core, "POST", path, query, Some(body))
}

fn api_delete(core: &Core, path: &str, query: &[(&str, &str)]) -> Result<()> {
    let token = access_token(core)?;
    let mut req = youtube::agent().delete(&format!("{API}/{path}")).header("Authorization", &format!("Bearer {token}"));
    for (k, v) in query {
        req = req.query(*k, *v);
    }
    let mut resp = req.call().context("couldn't reach YouTube")?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        let v: Value = resp.body_mut().read_json().unwrap_or(Value::Null);
        return Err(api_error(status, &v).into());
    }
    Ok(())
}

fn api_error(status: u16, v: &Value) -> ApiError {
    let reason = v["error"]["errors"][0]["reason"].as_str().unwrap_or_default().to_string();
    let raw = v["error"]["message"].as_str().unwrap_or("no details").to_string();
    let message = match reason.as_str() {
        "quotaExceeded" => "YouTube's daily limit for your Google project is used up (it resets at midnight Pacific time)".to_string(),
        "youtubeSignupRequired" | "channelNotFound" => "your Google account has no YouTube channel yet — open youtube.com and create one first".to_string(),
        "playlistNotFound" => "YouTube doesn't know that playlist (deleted, or private and not yours)".to_string(),
        "accessNotConfigured" | "SERVICE_DISABLED" => {
            "the YouTube Data API v3 isn't enabled in your Google Cloud project — enable it under APIs & Services → Library".to_string()
        }
        "forbidden" | "insufficientPermissions" => format!("YouTube refused: {raw}"),
        _ => format!("YouTube answered {status}: {raw}"),
    };
    ApiError { reason, message }
}

// ---------------------------------------------------------------------------------------------
// Playlists

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountPlaylist {
    pub id: String,
    pub title: String,
    pub count: Option<u64>,
    /// "public", "unlisted" or "private"
    pub privacy: String,
    pub thumbnail: Option<String>,
}

/// The account's playlists, Liked videos first.
pub fn my_playlists(core: &Core) -> Result<Vec<AccountPlaylist>> {
    let mut out = Vec::new();
    if let Some(likes) = load(core).likes_id {
        out.push(AccountPlaylist { id: likes, title: "Liked videos".into(), count: None, privacy: "private".into(), thumbnail: None });
    }
    let mut page = String::new();
    for _ in 0..20 {
        let mut q = vec![("part", "snippet,contentDetails,status"), ("mine", "true"), ("maxResults", "50")];
        if !page.is_empty() {
            q.push(("pageToken", page.as_str()));
        }
        let v = api_get(core, "playlists", &q)?;
        for p in v["items"].as_array().into_iter().flatten() {
            out.push(AccountPlaylist {
                id: p["id"].as_str().unwrap_or_default().to_string(),
                title: p["snippet"]["title"].as_str().unwrap_or_default().to_string(),
                count: p["contentDetails"]["itemCount"].as_u64(),
                privacy: p["status"]["privacyStatus"].as_str().unwrap_or("private").to_string(),
                thumbnail: p["snippet"]["thumbnails"]["medium"]["url"].as_str().map(str::to_string),
            });
        }
        match v["nextPageToken"].as_str() {
            Some(t) => page = t.to_string(),
            None => break,
        }
    }
    Ok(out)
}

/// A video in a playlist, as the API gives it (the song's artist is worked out later).
#[derive(Debug, Clone)]
pub struct Video {
    pub id: String,
    pub title: String,
    pub channel: String,
    pub duration: Option<f64>,
}

/// A playlist's name and videos (private ones too, if they're the account's).
pub fn playlist(core: &Core, id: &str) -> Result<(String, Vec<Video>)> {
    let acc = load(core);
    let name = if Some(id) == acc.likes_id.as_deref() {
        "Liked videos".to_string()
    } else {
        let v = api_get(core, "playlists", &[("part", "snippet"), ("id", id)])?;
        v["items"][0]["snippet"]["title"].as_str().unwrap_or_default().to_string()
    };
    let mut videos: Vec<Video> = Vec::new();
    let mut page = String::new();
    for _ in 0..200 {
        let mut q = vec![("part", "snippet,contentDetails"), ("playlistId", id), ("maxResults", "50")];
        if !page.is_empty() {
            q.push(("pageToken", page.as_str()));
        }
        let v = api_get(core, "playlistItems", &q)?;
        for it in v["items"].as_array().into_iter().flatten() {
            let vid = it["contentDetails"]["videoId"].as_str().unwrap_or_default();
            let title = it["snippet"]["title"].as_str().unwrap_or_default();
            // Deleted and private videos stay in playlists as placeholders.
            if !youtube::valid_video_id(vid) || title == "Deleted video" || title == "Private video" {
                continue;
            }
            videos.push(Video {
                id: vid.to_string(),
                title: title.to_string(),
                channel: it["snippet"]["videoOwnerChannelTitle"].as_str().unwrap_or_default().to_string(),
                duration: None,
            });
        }
        match v["nextPageToken"].as_str() {
            Some(t) => page = t.to_string(),
            None => break,
        }
    }
    // Lengths come from the videos themselves, 50 at a time.
    for chunk in videos.chunks_mut(50) {
        let ids = chunk.iter().map(|v| v.id.as_str()).collect::<Vec<_>>().join(",");
        let v = api_get(core, "videos", &[("part", "contentDetails"), ("id", &ids), ("maxResults", "50")])?;
        let lengths: HashMap<&str, f64> = v["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|i| Some((i["id"].as_str()?, iso_duration(i["contentDetails"]["duration"].as_str()?)?)))
            .collect();
        for video in chunk {
            video.duration = lengths.get(video.id.as_str()).copied();
        }
    }
    Ok((name, videos))
}

/// Creates a playlist on the account and returns its ID.
pub fn create_playlist(core: &Core, title: &str, privacy: &str) -> Result<String> {
    let body = json!({
        "snippet": { "title": title, "description": "Made with Playr" },
        "status": { "privacyStatus": privacy },
    });
    let v = api_post(core, "playlists", &[("part", "snippet,status")], &body)?;
    v["id"].as_str().map(str::to_string).context("YouTube didn't say what the new playlist is called")
}

pub fn add_to_playlist(core: &Core, playlist_id: &str, video_id: &str) -> Result<()> {
    let body = json!({ "snippet": { "playlistId": playlist_id, "resourceId": { "kind": "youtube#video", "videoId": video_id } } });
    api_post(core, "playlistItems", &[("part", "snippet")], &body)?;
    Ok(())
}

/// The videos already in one of the account's playlists (to skip them when adding again).
pub fn playlist_video_ids(core: &Core, playlist_id: &str) -> Result<Vec<String>> {
    Ok(playlist_entries(core, playlist_id)?.into_iter().map(|(video, _)| video).collect())
}

/// Takes one entry (from `playlist_entries`) out of a playlist.
pub fn remove_from_playlist(core: &Core, entry_id: &str) -> Result<()> {
    api_delete(core, "playlistItems", &[("id", entry_id)])
}

/// (video id, entry id) of everything in one of the account's playlists.
pub fn playlist_entries(core: &Core, playlist_id: &str) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    let mut page = String::new();
    for _ in 0..200 {
        let mut q = vec![("part", "contentDetails"), ("playlistId", playlist_id), ("maxResults", "50")];
        if !page.is_empty() {
            q.push(("pageToken", page.as_str()));
        }
        let v = api_get(core, "playlistItems", &q)?;
        out.extend(
            v["items"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|i| Some((i["contentDetails"]["videoId"].as_str()?.to_string(), i["id"].as_str()?.to_string()))),
        );
        match v["nextPageToken"].as_str() {
            Some(t) => page = t.to_string(),
            None => break,
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Small helpers

fn random_token(len: usize) -> String {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~";
    let mut bytes = vec![0u8; len];
    getrandom::fill(&mut bytes).expect("the system has no random numbers");
    bytes.iter().map(|b| CHARS[*b as usize % CHARS.len()] as char).collect()
}

fn base64url(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// Percent-encodes everything but the unreserved characters.
fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn parse_query(q: &str) -> HashMap<String, String> {
    let decode = |s: &str| -> String {
        let bytes = s.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'+' => out.push(b' '),
                b'%' if i + 2 < bytes.len() => {
                    match std::str::from_utf8(&bytes[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                        Some(b) => {
                            out.push(b);
                            i += 2;
                        }
                        None => out.push(b'%'),
                    }
                }
                b => out.push(b),
            }
            i += 1;
        }
        String::from_utf8_lossy(&out).to_string()
    };
    q.split('&').filter_map(|kv| kv.split_once('=')).map(|(k, v)| (decode(k), decode(v))).collect()
}

/// "PT1H2M3S" → 3723 seconds.
fn iso_duration(s: &str) -> Option<f64> {
    let rest = s.strip_prefix('P')?;
    let (days, time) = rest.split_once('T').unwrap_or((rest, ""));
    let mut total = days.strip_suffix('D').and_then(|d| d.parse::<f64>().ok()).unwrap_or(0.0) * 86400.0;
    let mut num = String::new();
    for c in time.chars() {
        match c {
            '0'..='9' | '.' => num.push(c),
            'H' | 'M' | 'S' => {
                let n: f64 = num.parse().ok()?;
                total += n * match c {
                    'H' => 3600.0,
                    'M' => 60.0,
                    _ => 1.0,
                };
                num.clear();
            }
            _ => return None,
        }
    }
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert_eq!(iso_duration("PT3M25S"), Some(205.0));
        assert_eq!(iso_duration("PT1H2M3S"), Some(3723.0));
        assert_eq!(iso_duration("P1DT1S"), Some(86401.0));
        assert_eq!(iso_duration("PT"), Some(0.0));
        assert_eq!(enc("http://127.0.0.1:5000"), "http%3A%2F%2F127.0.0.1%3A5000");
        let q = parse_query("state=abc&code=4%2F0Ab_x&scope=a+b%20c&bad=%zz");
        assert_eq!(q["code"], "4/0Ab_x");
        assert_eq!(q["scope"], "a b c");
        assert_eq!(q["bad"], "%zz");
        let t = random_token(48);
        assert_eq!(t.len(), 48);
        assert_ne!(t, random_token(48));
        // RFC 7636 appendix B.
        assert_eq!(base64url(&Sha256::digest(b"dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk")), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn api_errors_are_explained() {
        let v = json!({"error": {"code": 403, "message": "The request cannot be completed because you have exceeded your quota.", "errors": [{"reason": "quotaExceeded"}]}});
        let e: anyhow::Error = api_error(403, &v).into();
        assert!(is_quota(&e));
        assert!(e.to_string().contains("daily limit"));
        let e = api_error(404, &json!({"error": {"message": "nope", "errors": [{"reason": "weird"}]}}));
        assert_eq!(e.to_string(), "YouTube answered 404: nope");
    }

    #[test]
    fn loopback_takes_the_code() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let browser = std::thread::spawn(move || {
            // A spare connection first (browsers do that), then a wrong state, then the real one.
            drop(TcpStream::connect(("127.0.0.1", port)).unwrap());
            for target in ["/?state=nope&code=x", "/?state=s3cret&code=4%2Fabc&scope=x"] {
                let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
                write!(s, "GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
                let mut reply = String::new();
                let _ = s.read_to_string(&mut reply);
                assert!(reply.starts_with("HTTP/1.1"));
            }
        });
        assert_eq!(wait_for_code(&listener, "s3cret", Duration::from_secs(10)).unwrap(), "4/abc");
        browser.join().unwrap();
    }
}
