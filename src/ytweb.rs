//! Your YouTube account through the browser's sign-in (Settings → YouTube → Sign-in): YouTube
//! Music's own web API, with each request signed the way its website signs them. Lists your
//! playlists, reads private ones and your Liked music, creates playlists and adds songs.
//!
//! The cookies come from `youtube::sign_in_cookies` and stay in memory only, for a few minutes.
//! Unlike the official API (`ytapi`) there's no daily quota.

use crate::app_state::Core;
use crate::settings::YoutubeAccount;
use crate::youtube::{self, SearchResult};
use crate::ytapi::AccountPlaylist;
use anyhow::{bail, Context, Result};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

const API: &str = "https://music.youtube.com/youtubei/v1";
const ORIGIN: &str = "https://music.youtube.com";
/// How long cookies read from the browser are used before they're read again.
const KEEP_FOR: Duration = Duration::from_secs(10 * 60);
/// The longest Cookie header sent. A signed-in browser sends about 3 KB; Google's servers turn
/// away much more than 16 KB of headers, and the HTTP client can't send a line over 128 KB.
const COOKIE_MAX: usize = 8 * 1024;

/// How many of the browser's Google accounts are looked through at most.
const MAX_ACCOUNTS: u32 = 10;

pub const NO_SIGN_IN: &str = "choose the browser you're signed in to YouTube with under Settings → YouTube → Sign-in";

/// One of the Google accounts signed in to the browser, or one of their brand channels. A
/// browser can be signed in to several Google accounts side by side, and YouTube answers as the
/// first one unless asked for another.
#[derive(Debug, Clone, PartialEq)]
pub struct Account {
    /// Stays the same: the brand channel's page id, else the Google account's id.
    pub key: String,
    /// Its place among the browser's Google accounts (X-Goog-AuthUser), which changes when the
    /// browser signs in or out of one.
    slot: u32,
    /// For a brand channel.
    page_id: Option<String>,
    pub name: String,
    pub handle: String,
    /// An account without a channel has no YouTube library.
    pub has_channel: bool,
}

impl Account {
    /// "Folvin (@folvin)".
    pub fn label(&self) -> String {
        if self.handle.is_empty() {
            self.name.clone()
        } else {
            format!("{} ({})", self.name, self.handle)
        }
    }
}

/// The accounts of the browser's sign-in and the one Playr uses: None when the one chosen in
/// Settings isn't signed in any more.
#[derive(Debug, Clone)]
pub struct Accounts {
    pub list: Vec<Account>,
    pub active: Option<String>,
}

struct Session {
    /// The sign-in choice the cookies came from.
    choice: String,
    cookie: String,
    /// (scheme, cookie value) pairs for the Authorization header.
    sids: Vec<(&'static str, String)>,
    /// Every account signed in to the browser, in its order.
    accounts: Vec<Account>,
    read_at: Instant,
}

impl Session {
    /// "SAPISIDHASH <time>_<sha1(time sid origin)>", once per kind of SID cookie there is.
    fn authorization(&self) -> String {
        let ts = crate::util::now();
        self.sids
            .iter()
            .map(|(scheme, sid)| format!("{scheme} {ts}_{:x}", Sha1::digest(format!("{ts} {sid} {ORIGIN}").as_bytes())))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// A request signed as the browser's `slot`th Google account (and as one of its brand
    /// channels with `page_id`): the HTTP status and the answer.
    fn send(&self, slot: u32, page_id: Option<&str>, endpoint: &str, mut body: Value) -> Result<(u16, Value)> {
        body["context"] = youtube::ytm_context();
        if let Some(page) = page_id {
            body["context"]["user"] = json!({ "onBehalfOfUser": page });
        }
        let sep = if endpoint.contains('?') { '&' } else { '?' };
        let mut resp = crate::net::agent()
            .post(&format!("{API}/{endpoint}{sep}prettyPrint=false"))
            .header("Origin", ORIGIN)
            .header("X-Origin", ORIGIN)
            .header("Referer", "https://music.youtube.com/")
            .header("X-Goog-AuthUser", &slot.to_string())
            .header("Cookie", &self.cookie)
            .header("Authorization", &self.authorization())
            .send_json(&body)
            .context("couldn't reach YouTube Music")?;
        let status = resp.status().as_u16();
        Ok((status, resp.body_mut().with_config().limit(20 * 1024 * 1024).read_json().unwrap_or(Value::Null)))
    }

    /// The account chosen in Settings, else the first with a YouTube channel.
    fn active(&self, chosen: Option<&YoutubeAccount>) -> Result<&Account> {
        match chosen {
            Some(c) => self.accounts.iter().find(|a| a.key == c.key).with_context(|| {
                format!(
                    "{} isn't signed in to {} any more. Sign in to it there, or choose another account under Settings → YouTube → Account.",
                    c.name,
                    youtube::sign_in_name(&self.choice)
                )
            }),
            None => self.accounts.iter().find(|a| a.has_channel).or(self.accounts.first()).context("no YouTube accounts"),
        }
    }
}

fn refused(choice: &str) -> anyhow::Error {
    anyhow::anyhow!("YouTube didn't take {}. Check that you're signed in to YouTube there.", youtube::sign_in_source(choice))
}

/// The accounts in an `account/accounts_list` answer: the Google account's own, then its brand
/// channels.
fn accounts_in(v: &Value, slot: u32) -> Vec<Account> {
    let mut items = Vec::new();
    collect(v, "accountItem", &mut items);
    items
        .into_iter()
        .filter(|item| item["isDisabled"] != true)
        .filter_map(|item| {
            let tokens = item["serviceEndpoint"]["selectActiveIdentityEndpoint"]["supportedTokens"].as_array()?;
            let token = |kind: &str, field: &str| tokens.iter().find_map(|t| t[kind][field].as_str()).map(str::to_string);
            let page_id = token("pageIdToken", "pageId");
            Some(Account {
                key: page_id.clone().or_else(|| token("accountStateToken", "obfuscatedGaiaId"))?,
                slot,
                page_id,
                name: youtube::runs_text(&item["accountName"]),
                handle: youtube::runs_text(&item["channelHandle"]),
                has_channel: item["hasChannel"].as_bool().unwrap_or(false),
            })
        })
        .collect()
}

/// Every account of the sign-in. YouTube lists one Google account's channels at a time, so each
/// is asked in turn until one isn't signed in.
fn list_accounts(s: &Session) -> Result<Vec<Account>> {
    let mut out: Vec<Account> = Vec::new();
    for slot in 0..MAX_ACCOUNTS {
        let (status, v) = s.send(slot, None, "account/accounts_list", json!({}))?;
        let signed_out = status == 401 || logged_in(&v) == Some(false);
        if slot == 0 && signed_out {
            return Err(refused(&s.choice));
        }
        if slot == 0 && !(200..300).contains(&status) {
            bail!("YouTube Music refused (HTTP {status})");
        }
        let found = accounts_in(&v, slot);
        if signed_out || found.is_empty() {
            break;
        }
        for a in found {
            if !out.iter().any(|o| o.key == a.key) {
                out.push(a);
            }
        }
    }
    if out.is_empty() {
        bail!("YouTube didn't say which accounts {} is signed in to", youtube::sign_in_name(&s.choice));
    }
    Ok(out)
}

static SESSION: Mutex<Option<Arc<Session>>> = Mutex::new(None);

/// A sign-in is chosen in Settings.
pub fn signed_in(core: &Core) -> bool {
    choice(core).is_some()
}

fn choice(core: &Core) -> Option<String> {
    core.settings.read().youtube_sign_in.clone().filter(|s| !s.trim().is_empty())
}

fn open(core: &Core, choice: &str) -> Result<Session> {
    let ytdlp = core.tools.read().ytdlp.clone();
    let cookies = youtube::sign_in_cookies(choice, ytdlp.as_deref(), &core.cache_dir)?;
    let get = |name: &str| cookies.iter().find(|c| c.name == name).map(|c| c.value.clone());
    let Some(sapisid) = get("SAPISID").or_else(|| get("__Secure-3PAPISID")) else {
        // Say which profile was read: a browser can have more than one.
        let read = youtube::sign_in_profile(choice).map(|p| format!(" (Playr read the profile in {})", p.display())).unwrap_or_default();
        bail!("{} isn't signed in to YouTube{read}. Sign in on youtube.com there, then try again.", youtube::sign_in_name(choice));
    };
    let mut sids = vec![("SAPISIDHASH", sapisid)];
    sids.extend(get("__Secure-1PAPISID").map(|s| ("SAPISID1PHASH", s)));
    sids.extend(get("__Secure-3PAPISID").map(|s| ("SAPISID3PHASH", s)));
    let mut s = Session { choice: choice.to_string(), cookie: cookie_header(cookies), sids, accounts: Vec::new(), read_at: Instant::now() };
    s.accounts = list_accounts(&s)?;
    Ok(s)
}

/// One value per name, music.youtube.com's own before the ones for all of youtube.com, at most
/// `COOKIE_MAX` long whatever the browser has piled up: the sign-in's own cookies (SID, SAPISID,
/// __Secure-1PSIDTS, SIDCC… and LOGIN_INFO) go in first, then the rest while there's room,
/// shortest first.
fn cookie_header(mut cookies: Vec<youtube::Cookie>) -> String {
    cookies.sort_by_key(|c| std::cmp::Reverse(c.host.trim_start_matches('.').len()));
    let mut seen = HashSet::new();
    cookies.retain(|c| seen.insert(c.name.clone()));
    cookies.sort_by_key(|c| (!(c.name.contains("SID") || c.name == "LOGIN_INFO"), c.name.len() + c.value.len()));
    let mut header = String::new();
    for c in cookies {
        let sep = if header.is_empty() { "" } else { "; " };
        if header.len() + sep.len() + c.name.len() + 1 + c.value.len() <= COOKIE_MAX {
            header += &format!("{sep}{}={}", c.name, c.value);
        }
    }
    header
}

fn session(core: &Core) -> Result<Arc<Session>> {
    let choice = choice(core).context(NO_SIGN_IN)?;
    // Held while reading, so two requests at once don't both read the browser.
    let mut slot = SESSION.lock();
    if let Some(s) = slot.as_ref().filter(|s| s.choice == choice && s.read_at.elapsed() < KEEP_FOR) {
        return Ok(s.clone());
    }
    let s = Arc::new(open(core, &choice)?);
    *slot = Some(s.clone());
    Ok(s)
}

/// Reads the cookies again next time (they were refused, or the sign-in changed).
pub fn forget() {
    *SESSION.lock() = None;
}

/// Whether YouTube took a request as signed in, as its answer says.
fn logged_in(v: &Value) -> Option<bool> {
    v["responseContext"]["serviceTrackingParams"]
        .as_array()?
        .iter()
        .flat_map(|s| s["params"].as_array().into_iter().flatten())
        .find(|p| p["key"] == "logged_in")
        .map(|p| p["value"] == "1")
}

fn chosen(core: &Core) -> Option<YoutubeAccount> {
    core.settings.read().youtube_account.clone()
}

/// A request as the account Playr uses.
fn post(core: &Core, endpoint: &str, body: Value) -> Result<Value> {
    let s = session(core)?;
    let account = s.active(chosen(core).as_ref())?;
    let (status, v) = s.send(account.slot, account.page_id.as_deref(), endpoint, body)?;
    if status == 401 || logged_in(&v) == Some(false) {
        forget();
        return Err(refused(&s.choice));
    }
    if !(200..300).contains(&status) {
        let message = v["error"]["message"].as_str().unwrap_or("");
        bail!("YouTube Music refused (HTTP {status}){}{message}", if message.is_empty() { "" } else { ": " });
    }
    Ok(v)
}

/// The signed-in account, e.g. "Folvin (@folvin)".
pub fn account_name(core: &Core) -> Result<String> {
    let v = post(core, "account/account_menu", json!({}))?;
    let header = youtube::find_key(&v, "activeAccountHeaderRenderer").context("YouTube didn't say which account this is")?;
    let name = youtube::runs_text(&header["accountName"]);
    let handle = youtube::runs_text(&header["channelHandle"]);
    Ok(if handle.is_empty() { name } else { format!("{name} ({handle})") })
}

/// Checks the sign-in with fresh cookies.
pub fn test(core: &Core) -> Result<String> {
    forget();
    account_name(core)
}

/// The accounts of the browser's sign-in, and the one Playr uses.
pub fn accounts(core: &Core) -> Result<Accounts> {
    let s = session(core)?;
    let active = s.active(chosen(core).as_ref()).ok().map(|a| a.key.clone());
    Ok(Accounts { list: s.accounts.clone(), active })
}

/// The account Playr uses.
pub fn active_account(core: &Core) -> Result<Account> {
    let s = session(core)?;
    Ok(s.active(chosen(core).as_ref())?.clone())
}

fn collect<'a>(v: &'a Value, key: &str, out: &mut Vec<&'a Value>) {
    match v {
        Value::Object(map) => {
            for (k, child) in map {
                if k == key {
                    out.push(child);
                } else {
                    collect(child, key, out);
                }
            }
        }
        Value::Array(arr) => arr.iter().for_each(|c| collect(c, key, out)),
        _ => {}
    }
}

/// A tile of the library's playlist grid.
fn library_playlist(item: &Value) -> Option<AccountPlaylist> {
    let browse_id = item["navigationEndpoint"]["browseEndpoint"]["browseId"]
        .as_str()
        .or_else(|| item["title"]["runs"][0]["navigationEndpoint"]["browseEndpoint"]["browseId"].as_str())?;
    // Playlists only ("VL…"), not the "New playlist" tile.
    let id = browse_id.strip_prefix("VL").filter(|id| !id.is_empty())?.to_string();
    // "Your Name • 12 songs"
    let count = item["subtitle"]["runs"].as_array().into_iter().flatten().filter_map(|r| r["text"].as_str()).find_map(|t| {
        let (n, unit) = t.trim().split_once(' ')?;
        matches!(unit.trim_end_matches('s'), "song" | "track" | "video" | "episode").then_some(())?;
        n.replace(',', "").parse().ok()
    });
    let thumbnail = youtube::find_key(&item["thumbnailRenderer"], "thumbnails")
        .and_then(|t| t.as_array()?.last()?["url"].as_str())
        .map(str::to_string);
    Some(AccountPlaylist { id, title: youtube::runs_text(&item["title"]), count, privacy: String::new(), thumbnail })
}

/// The playlists in your library, Liked music first.
pub fn my_playlists(core: &Core) -> Result<Vec<AccountPlaylist>> {
    let mut v = post(core, "browse", json!({ "browseId": "FEmusic_liked_playlists" }))?;
    let mut out: Vec<AccountPlaylist> = Vec::new();
    for _ in 0..40 {
        let mut items = Vec::new();
        collect(&v, "musicTwoRowItemRenderer", &mut items);
        for p in items.into_iter().filter_map(library_playlist) {
            if !out.iter().any(|o| o.id == p.id) {
                out.push(p);
            }
        }
        // Older pages continue by URL, newer ones by a token in the body.
        if let Some(token) = youtube::find_key(&v, "nextContinuationData").and_then(|c| c["continuation"].as_str()) {
            v = post(core, &format!("browse?ctoken={token}&continuation={token}&type=next"), json!({}))?;
        } else if let Some(token) = youtube::find_key(&v, "continuationCommand").and_then(|c| c["token"].as_str()) {
            v = post(core, "browse", json!({ "continuation": token }))?;
        } else {
            break;
        }
    }
    out.sort_by_key(|p| p.id != "LM");
    Ok(out)
}

/// A playlist you can see signed in (private ones, "LM" for Liked music): its name and songs.
/// None when there's no such playlist (deleted, or another account's private one).
pub fn playlist(core: &Core, id: &str) -> Result<Option<(String, Vec<SearchResult>)>> {
    Ok(playlist_full(core, id)?.map(|p| (p.name, p.songs.into_iter().map(|(r, _)| r).collect())))
}

/// Like `playlist`, with each song's entry in the playlist and whether it's yours to edit.
pub fn playlist_full(core: &Core, id: &str) -> Result<Option<youtube::BrowsedPlaylist>> {
    let p = youtube::browse_playlist_full(id, |body| post(core, "browse", body.clone()))?;
    Ok((!p.name.is_empty() || !p.songs.is_empty()).then_some(p))
}

fn edit_playlist(core: &Core, playlist_id: &str, actions: Vec<Value>, what: &str) -> Result<()> {
    let v = post(core, "browse/edit_playlist", json!({ "playlistId": playlist_id, "actions": actions }))?;
    match v["status"].as_str() {
        Some(s) if s.contains("SUCCEEDED") => Ok(()),
        s => bail!("YouTube didn't {what} ({})", s.unwrap_or("no answer")),
    }
}

/// Takes songs out of one of your playlists: (video id, its entry in the playlist).
pub fn remove_from_playlist(core: &Core, playlist_id: &str, entries: &[(String, String)]) -> Result<()> {
    let actions = entries
        .iter()
        .map(|(video, entry)| json!({ "action": "ACTION_REMOVE_VIDEO", "removedVideoId": video, "setVideoId": entry }))
        .collect();
    edit_playlist(core, playlist_id, actions, "take the songs out")
}

pub fn rename_playlist(core: &Core, playlist_id: &str, name: &str) -> Result<()> {
    edit_playlist(core, playlist_id, vec![json!({ "action": "ACTION_SET_PLAYLIST_NAME", "playlistName": name })], "rename the playlist")
}

/// Takes a song out of your Liked music.
pub fn unlike(core: &Core, video_id: &str) -> Result<()> {
    post(core, "like/removelike", json!({ "target": { "videoId": video_id } }))?;
    Ok(())
}

/// Adds a song to your Liked music.
pub fn like(core: &Core, video_id: &str) -> Result<()> {
    post(core, "like/like", json!({ "target": { "videoId": video_id } }))?;
    Ok(())
}

/// Makes an empty playlist. `privacy`: "private", "unlisted" or "public".
pub fn create_playlist(core: &Core, title: &str, privacy: &str) -> Result<String> {
    let v = post(core, "playlist/create", json!({ "title": title, "description": "", "privacyStatus": privacy.to_uppercase() }))?;
    v["playlistId"].as_str().map(str::to_string).context("YouTube didn't make the playlist")
}

/// Adds songs to the end of a playlist (ones already on it are skipped by YouTube).
pub fn add_to_playlist(core: &Core, playlist_id: &str, video_ids: &[String]) -> Result<()> {
    let actions: Vec<Value> = video_ids
        .iter()
        .map(|v| json!({ "action": "ACTION_ADD_VIDEO", "addedVideoId": v, "dedupeOption": "DEDUPE_OPTION_SKIP" }))
        .collect();
    let v = post(core, "browse/edit_playlist", json!({ "playlistId": playlist_id, "actions": actions }))?;
    match v["status"].as_str() {
        Some(s) if s.contains("SUCCEEDED") => Ok(()),
        s => bail!("YouTube didn't add {} ({})", if video_ids.len() == 1 { "the song" } else { "the songs" }, s.unwrap_or("no answer")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_like_the_website() {
        let s = Session {
            choice: "librewolf".into(),
            cookie: String::new(),
            sids: vec![("SAPISIDHASH", "abc/def".into()), ("SAPISID3PHASH", "xyz".into())],
            accounts: Vec::new(),
            read_at: Instant::now(),
        };
        let auth = s.authorization();
        let parts: Vec<&str> = auth.split(' ').collect();
        assert_eq!(parts.len(), 4, "{auth}");
        assert_eq!(parts[0], "SAPISIDHASH");
        let (ts, hash) = parts[1].split_once('_').unwrap();
        assert_eq!(hash, format!("{:x}", Sha1::digest(format!("{ts} abc/def {ORIGIN}").as_bytes())));
        assert_eq!(hash.len(), 40);
        assert_eq!(parts[2], "SAPISID3PHASH");
    }

    #[test]
    fn accounts_and_brand_channels() {
        let item = |name: &str, handle: &str, has_channel: bool, page: Option<&str>| {
            let mut tokens = vec![
                json!({ "accountStateToken": { "hasChannel": has_channel, "isMerged": false, "obfuscatedGaiaId": "111" } }),
                json!({ "offlineCacheKeyToken": { "clientCacheKey": "k" } }),
            ];
            tokens.extend(page.map(|p| json!({ "pageIdToken": { "pageId": p } })));
            json!({ "accountItemSectionRenderer": { "contents": [{ "accountItem": {
                "accountName": { "runs": [{ "text": name }] },
                "channelHandle": { "runs": [{ "text": handle }] },
                "hasChannel": has_channel, "isSelected": page.is_none(), "isDisabled": false,
                "serviceEndpoint": { "selectActiveIdentityEndpoint": { "supportedTokens": tokens } },
            } }] } })
        };
        let answer = json!({ "actions": [{ "getMultiPageMenuAction": { "menu": { "multiPageMenuRenderer": { "sections": [
            { "accountSectionListRenderer": { "contents": [item("Folvin", "@folvin", true, None), item("Band", "@band", true, Some("222"))] } },
        ] } } } }] });
        let found = accounts_in(&answer, 1);
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].key.as_str(), found[0].slot, found[0].page_id.as_deref(), found[0].label()), ("111", 1, None, "Folvin (@folvin)".into()));
        assert_eq!((found[1].key.as_str(), found[1].page_id.as_deref()), ("222", Some("222")));
        assert!(accounts_in(&json!({ "selectText": {} }), 0).is_empty());

        // The chosen one, else the first with a channel.
        let account = |key: &str, slot: u32, has_channel: bool| Account {
            key: key.into(),
            slot,
            page_id: None,
            name: key.into(),
            handle: String::new(),
            has_channel,
        };
        let s = Session {
            choice: "librewolf".into(),
            cookie: String::new(),
            sids: Vec::new(),
            accounts: vec![account("a", 0, false), account("b", 1, true), account("c", 2, true)],
            read_at: Instant::now(),
        };
        assert_eq!(s.active(None).unwrap().key, "b");
        let chosen = |key: &str| YoutubeAccount { key: key.into(), name: "Gold Play".into() };
        assert_eq!(s.active(Some(&chosen("c"))).unwrap().slot, 2);
        let gone = s.active(Some(&chosen("d"))).unwrap_err().to_string();
        assert!(gone.starts_with("Gold Play isn't signed in to LibreWolf any more"), "{gone}");
    }

    #[test]
    fn cookie_header_stays_short() {
        let cookie = |host: &str, name: &str, value: &str| youtube::Cookie { host: host.into(), name: name.into(), value: value.into(), expires: 0 };
        let mut jar = vec![cookie(".youtube.com", "PREF", "all"), cookie("music.youtube.com", "PREF", "music"), cookie(".youtube.com", "YSC", "y")];
        assert_eq!(cookie_header(jar.clone()), "YSC=y; PREF=music");
        // A profile in daily use: 2 KB "ST-…" cookies by the hundred, and the sign-in after them.
        jar.extend((0..300).map(|i| cookie(".youtube.com", &format!("ST-{i:x}"), &"x".repeat(2300))));
        for name in ["SID", "HSID", "SSID", "APISID", "SAPISID", "__Secure-1PSID", "__Secure-3PSID", "__Secure-1PSIDTS", "SIDCC", "LOGIN_INFO"] {
            jar.push(cookie(".youtube.com", name, &"s".repeat(150)));
        }
        let header = cookie_header(jar);
        assert!(header.len() <= COOKIE_MAX, "{}", header.len());
        assert!(header.starts_with("SID="), "the sign-in goes first");
        assert!(header.contains("; LOGIN_INFO=") && header.contains("; SAPISID=") && header.contains("; PREF=music"));
    }

    /// Each account of a sign-in and how many playlists it has, through the real code (reads
    /// only). `PLAYR_DATA_DIR=<empty scratch> PLAYR_SIGN_IN=librewolf cargo test live_accounts -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_accounts() {
        assert!(std::env::var_os("PLAYR_DATA_DIR").is_some(), "use a scratch profile");
        let core = Core::init().unwrap();
        core.settings.write().youtube_sign_in = Some(std::env::var("PLAYR_SIGN_IN").unwrap_or_else(|_| "librewolf".into()));
        let found = accounts(&core).unwrap();
        let default = found.list.iter().find(|a| found.active.as_ref() == Some(&a.key)).map(Account::label);
        println!("{} accounts, used when none is chosen: {default:?}", found.list.len());
        let wanted = std::env::var("PLAYR_PLAYLIST").ok();
        for a in &found.list {
            core.settings.write().youtube_account = Some(YoutubeAccount { key: a.key.clone(), name: a.label() });
            match my_playlists(&core) {
                Ok(lists) => {
                    let has = wanted.as_ref().map(|w| lists.iter().any(|p| &p.id == w));
                    println!("  {} (slot {}, channel {}): {} playlists, Liked music {}, the one asked for: {has:?}",
                        a.label(), a.slot, a.has_channel, lists.len(), lists.iter().any(|p| p.id == "LM"));
                }
                Err(e) => println!("  {}: {e:#}", a.label()),
            }
        }
    }

    /// The Cookie header a Firefox-based browser or cookies.txt gives, cookie names only (nothing
    /// is sent). `PLAYR_SIGN_IN=librewolf cargo test sign_in_cookie_header -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn sign_in_cookie_header() {
        let choice = std::env::var("PLAYR_SIGN_IN").unwrap_or_else(|_| "librewolf".into());
        let header = cookie_header(youtube::sign_in_cookies(&choice, None, &std::env::temp_dir()).unwrap());
        let names: Vec<&str> = header.split("; ").filter_map(|c| c.split_once('=').map(|(n, _)| n)).collect();
        println!("{choice}: {} bytes, {} cookies: {names:?}", header.len(), names.len());
    }

    #[test]
    fn reads_the_signed_in_flag() {
        let params = |v: &str| json!({ "responseContext": { "serviceTrackingParams": [
            { "service": "CSI", "params": [{ "key": "c", "value": "WEB_REMIX" }] },
            { "service": "GFEEDBACK", "params": [{ "key": "logged_in", "value": v }] },
        ] } });
        assert_eq!(logged_in(&params("1")), Some(true));
        assert_eq!(logged_in(&params("0")), Some(false));
        assert_eq!(logged_in(&json!({ "error": { "code": 400 } })), None);
    }

    #[test]
    fn library_tiles() {
        let tile = |browse_id: &str, subtitle: &[&str]| json!({
            "title": { "runs": [{ "text": "Road trip", "navigationEndpoint": { "browseEndpoint": { "browseId": browse_id } } }] },
            "subtitle": { "runs": subtitle.iter().map(|t| json!({ "text": t })).collect::<Vec<_>>() },
            "thumbnailRenderer": { "musicThumbnailRenderer": { "thumbnail": { "thumbnails": [{ "url": "small" }, { "url": "big" }] } } },
        });
        let p = library_playlist(&tile("VLPLabc", &["Folvin", " • ", "1,204 songs"])).unwrap();
        assert_eq!((p.id.as_str(), p.title.as_str(), p.count, p.thumbnail.as_deref()), ("PLabc", "Road trip", Some(1204), Some("big")));
        assert_eq!(library_playlist(&tile("VLLM", &["Auto playlist"])).unwrap().count, None);
        assert!(library_playlist(&tile("MPREb_album", &[])).is_none());
        assert!(library_playlist(&json!({ "title": { "runs": [{ "text": "New playlist" }] } })).is_none());
    }
}
