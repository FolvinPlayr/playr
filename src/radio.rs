//! The radio slots on the Mixes n' Radio page. A slot holds whatever link the user gave it:
//! an internet radio stream (Icecast, Shoutcast, AzuraCast…), a .pls / .m3u / .m3u8 playlist
//! of one, a live video on YouTube (or another site yt-dlp knows), or a YouTube radio / mix,
//! which plays endless songs instead of one stream.

use crate::app_state::Core;
use crate::player::OnlineItem;
use crate::{db, shazam, tags, util, youtube};
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Duration;

/// The most radio slots Settings lets the page have.
pub const MAX_SLOTS: usize = 100;
const KV: &str = "radio_slots";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Station {
    /// The link as the user gave it.
    pub link: String,
    pub name: String,
    /// "source" when saved: a queue item's own "kind" says it's a station.
    #[serde(rename = "source")]
    pub kind: Kind,
    pub image: Option<String>,
    /// A picture the user chose for the slot (a file in `art_dir`), shown instead of `image`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub art: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Kind {
    /// An audio stream Playr reads itself (and so knows the titles of the songs on air).
    Stream { url: String },
    /// One ffmpeg reads: HLS, old Shoutcast servers.
    Ffmpeg { url: String },
    /// A live video (YouTube, a station's page): its stream is looked up with yt-dlp each time.
    Live,
    /// YouTube Music radio: songs, one after another, without end.
    YouTube { list: String, video: Option<String> },
}

impl Station {
    pub fn kind_label(&self) -> &'static str {
        match &self.kind {
            Kind::Stream { .. } | Kind::Ffmpeg { .. } => "Internet radio",
            Kind::Live if is_youtube(&self.link) => "YouTube live",
            Kind::Live => "Live stream",
            Kind::YouTube { .. } => "YouTube radio",
        }
    }

    /// Plays songs (YouTube radio), not one live stream.
    pub fn plays_songs(&self) -> bool {
        matches!(self.kind, Kind::YouTube { .. })
    }
}

/// The saved slots. Slots past the number Settings asks for are kept (they show again when the
/// number goes back up); empty ones at the end aren't saved.
pub fn load(core: &Core) -> Vec<Option<Station>> {
    db::kv_get(&core.db.lock(), KV).ok().flatten().and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default()
}

pub fn save(core: &Core, slots: &[Option<Station>]) -> Result<()> {
    let used = slots.iter().rposition(Option::is_some).map_or(0, |i| i + 1);
    db::kv_set(&core.db.lock(), KV, &serde_json::to_string(&slots[..used])?)
}

fn art_dir(core: &Core) -> PathBuf {
    core.data_dir.join("radio-art")
}

/// Where a slot's own picture is kept.
pub fn art_path(core: &Core, name: &str) -> String {
    util::path_str(&art_dir(core).join(name))
}

/// Keeps a copy of a picture chosen for a station (not squared: radio cards are wide) and
/// returns its file name.
pub fn save_art(core: &Core, picked: &str) -> Result<String> {
    let bytes = std::fs::read(picked).context("couldn't read that picture")?;
    let jpeg = tags::to_cover_jpeg(&bytes, 960, false)?;
    // A new name each time, so the old picture isn't still shown from memory.
    let name = format!("{:016x}.jpg", util::hash64(format!("{picked}|{:?}", std::time::SystemTime::now()).as_bytes()) ^ util::hash64(&jpeg));
    std::fs::create_dir_all(art_dir(core))?;
    std::fs::write(art_dir(core).join(&name), jpeg)?;
    Ok(name)
}

pub fn remove_art(core: &Core, name: &str) {
    let _ = std::fs::remove_file(art_dir(core).join(name));
}

// ---------------------------------------------------------------------------------------------
// What a link is

fn host(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit('@').next().unwrap_or(host);
    host.split(':').next().unwrap_or(host).to_lowercase()
}

fn is_youtube(url: &str) -> bool {
    let h = host(url);
    let h = h.trim_start_matches("www.").trim_start_matches("m.").trim_start_matches("music.");
    matches!(h, "youtube.com" | "youtu.be" | "youtube-nocookie.com")
}

/// A query parameter's value ("v", "list").
fn param(url: &str, key: &str) -> Option<String> {
    let query = url.split_once('?')?.1.split('#').next()?;
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == key && !v.is_empty()).then(|| v.replace("%2D", "-").replace("%5F", "_"))
    })
}

/// The video a YouTube link points at: ?v=, youtu.be/<id>, /live/<id>, /shorts/<id>.
fn video_id(url: &str) -> Option<String> {
    if let Some(v) = param(url, "v").filter(|v| youtube::valid_video_id(v)) {
        return Some(v);
    }
    let path = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let mut parts = path.split(['?', '#']).next()?.split('/').skip(1);
    let first = parts.next()?;
    let id = if host(url).ends_with("youtu.be") { first } else if matches!(first, "live" | "shorts" | "embed") { parts.next()? } else { return None };
    youtube::valid_video_id(id).then(|| id.to_string())
}

/// Works out what a pasted link is and names it. Asks the network (and yt-dlp for web pages),
/// so it takes a moment.
pub fn probe(core: &Core, link: &str) -> Result<Station> {
    let mut link = link.trim().to_string();
    if link.is_empty() {
        bail!("Paste a link first");
    }
    if !link.contains("://") {
        link = format!("https://{link}");
    }
    if is_youtube(&link) {
        return probe_youtube(core, &link);
    }
    match probe_http(&link, 0)? {
        Some(st) => Ok(st),
        // A web page: maybe one yt-dlp can find a live stream on.
        None => {
            let dl = youtube::YtDlp::from_core(core).map_err(|_| not_a_stream())?;
            let (live, title, channel, image) = youtube::link_info(&dl, &link).map_err(|_| not_a_stream())?;
            if !live {
                bail!("That page doesn't have a live stream on it right now");
            }
            Ok(Station { name: first_of(&[&title, &channel, &host(&link)]), link, kind: Kind::Live, image, art: None })
        }
    }
}

fn not_a_stream() -> anyhow::Error {
    anyhow!("That link is a web page, not a radio stream. Look for the station's stream link (it often ends in .mp3, .aac, .m3u or .pls).")
}

fn first_of(names: &[&str]) -> String {
    names.iter().map(|n| live_title(n)).find(|n| !n.is_empty()).unwrap_or("Radio").to_string()
}

/// yt-dlp puts the time it looked at the end of a live video's title: "lofi radio 2026-12-18 23:33".
fn live_title(t: &str) -> &str {
    let t = t.trim();
    let b = t.as_bytes();
    let stamp = b.len() >= 17 && {
        let s = &b[b.len() - 16..];
        s.iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            10 => *c == b' ',
            13 => *c == b':',
            _ => c.is_ascii_digit(),
        }) && b[b.len() - 17] == b' '
    };
    if stamp { t[..t.len() - 17].trim_end() } else { t }
}

fn probe_youtube(core: &Core, link: &str) -> Result<Station> {
    let video = video_id(link);
    // A YouTube mix or YouTube Music radio: songs.
    if let Some(list) = param(link, "list").filter(|l| l.starts_with("RD")) {
        return youtube_radio(link, list, video, None);
    }
    if let Some(v) = &video {
        let dl = youtube::YtDlp::from_core(core)?;
        let (live, title, channel, image) = youtube::link_info(&dl, &format!("https://www.youtube.com/watch?v={v}"))?;
        if live {
            return Ok(Station { link: link.to_string(), name: first_of(&[&title, &channel]), kind: Kind::Live, image, art: None });
        }
        // An ordinary song or video: the radio that starts from it.
        return youtube_radio(link, format!("RDAMVM{v}"), Some(v.clone()), None);
    }
    if let Some(list) = param(link, "list") {
        let name = youtube::browse_playlist(&list).ok().map(|p| p.name).filter(|n| !n.is_empty());
        return youtube_radio(link, format!("RDAMPL{list}"), None, name);
    }
    // A channel's /live page and the like.
    let dl = youtube::YtDlp::from_core(core)?;
    let (live, title, channel, image) = youtube::link_info(&dl, link)?;
    if !live {
        bail!("That channel isn't live right now");
    }
    Ok(Station { link: link.to_string(), name: first_of(&[&title, &channel]), kind: Kind::Live, image, art: None })
}

fn youtube_radio(link: &str, list: String, video: Option<String>, seed_name: Option<String>) -> Result<Station> {
    let (songs, _) = youtube::radio(&list, video.as_deref(), None).context("YouTube Music didn't answer")?;
    let first = songs.first().ok_or_else(|| anyhow!("YouTube Music has no radio for that link"))?;
    let name = match seed_name {
        Some(n) => format!("{n} radio"),
        None => format!("{} radio", first.title),
    };
    Ok(Station { link: link.to_string(), name, kind: Kind::YouTube { list, video }, image: first.thumbnail_large.clone(), art: None })
}

fn probe_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(15)))
        .timeout_recv_body(Some(Duration::from_secs(15)))
        .http_status_as_error(false)
        .user_agent("Playr/2 (internet radio)")
        .build()
        .into()
}

/// An HTTP link: a stream (Some), a playlist that leads to one (Some), or a web page (None).
fn probe_http(url: &str, depth: u32) -> Result<Option<Station>> {
    let resp = match probe_agent().get(url).header("Icy-MetaData", "1").call() {
        Ok(r) => r,
        // Old Shoutcast servers answer "ICY 200 OK", which isn't HTTP: ffmpeg reads those.
        Err(e) if matches!(e, ureq::Error::Protocol(_)) => {
            return Ok(Some(Station { link: url.to_string(), name: host(url), kind: Kind::Ffmpeg { url: url.to_string() }, image: None, art: None }));
        }
        Err(e) => bail!("couldn't reach that address ({e})"),
    };
    let status = resp.status().as_u16();
    if status >= 400 {
        bail!("the address answered HTTP {status}");
    }
    let header = |name: &str| resp.headers().get(name).and_then(|v| v.to_str().ok()).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    let ct = header("content-type").unwrap_or_default().to_lowercase();
    let icy_name = header("icy-name").filter(|n| !matches!(n.to_lowercase().as_str(), "no name" | "unspecified name" | "unknown"));
    let path = url.split(['?', '#']).next().unwrap_or(url).to_lowercase();
    let playlist = ct.contains("mpegurl") || ct.contains("scpls") || ct.contains("xspf") || [".m3u", ".m3u8", ".pls", ".xspf"].iter().any(|e| path.ends_with(e));
    let name = icy_name.unwrap_or_else(|| host(url));
    if playlist {
        let text = resp.into_body().with_config().limit(512 * 1024).read_to_string().context("couldn't read the playlist")?;
        if text.contains("#EXT-X-") {
            return Ok(Some(Station { link: url.to_string(), name, kind: Kind::Ffmpeg { url: url.to_string() }, image: None, art: None }));
        }
        let entries = playlist_entries(&text);
        if depth >= 2 {
            bail!("that playlist only leads to more playlists");
        }
        for entry in entries.iter().take(3) {
            if let Ok(Some(mut st)) = probe_http(entry, depth + 1) {
                st.link = url.to_string();
                return Ok(Some(st));
            }
        }
        bail!("none of the streams in that playlist answered");
    }
    let audio = ct.starts_with("audio/") || ct.contains("ogg") || ct.contains("aac") || ct.contains("mpeg") || header("icy-metaint").is_some();
    if audio {
        return Ok(Some(Station { link: url.to_string(), name, kind: Kind::Stream { url: url.to_string() }, image: None, art: None }));
    }
    if ct.contains("mp2t") || ct.contains("octet-stream") {
        return Ok(Some(Station { link: url.to_string(), name, kind: Kind::Ffmpeg { url: url.to_string() }, image: None, art: None }));
    }
    Ok(None)
}

/// The stream addresses in a .pls, .m3u or .xspf playlist, in order.
fn playlist_entries(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines().map(str::trim) {
        // .pls: "File1=http://…"; .m3u: one address a line; .xspf: <location>…</location>
        let candidate = if let Some((k, v)) = line.split_once('=').filter(|(k, _)| k.to_lowercase().starts_with("file")) {
            let _ = k;
            v.trim()
        } else if let Some(rest) = line.split("<location>").nth(1) {
            rest.split("</location>").next().unwrap_or("").trim()
        } else {
            line
        };
        if candidate.starts_with("http://") || candidate.starts_with("https://") {
            out.push(candidate.replace("&amp;", "&"));
        }
    }
    out
}

/// Where to read a station's sound right now: (address, whether ffmpeg reads it).
pub fn stream_source(core: &Core, st: &Station) -> Result<(String, bool)> {
    match &st.kind {
        Kind::Stream { url } => Ok((url.clone(), false)),
        Kind::Ffmpeg { url } => Ok((url.clone(), true)),
        Kind::Live => {
            let dl = youtube::YtDlp::from_core(core)?;
            Ok((youtube::live_stream_url(&dl, &st.link)?, true))
        }
        Kind::YouTube { .. } => bail!("YouTube radio plays songs, not a stream"),
    }
}

// ---------------------------------------------------------------------------------------------
// What's on air

/// A song heard on the radio, and the same song on YouTube Music when it was found there.
#[derive(Clone, Debug)]
pub struct Identified {
    pub title: String,
    pub artist: String,
    /// "Shazam" or "the station".
    pub by: &'static str,
    pub song: Option<OnlineItem>,
}

/// Recognises the song on air from the last seconds heard; when Shazam doesn't know it, the
/// station's own title (`said`, "Artist - Title") is used if there is one.
pub fn identify(samples: &[f32], rate: u32, said: Option<&str>) -> Result<Identified> {
    let heard = match shazam::listen_samples(samples, rate) {
        shazam::Outcome::Heard(h) => Some((h.title, h.artist, "Shazam")),
        shazam::Outcome::Unknown => None,
        shazam::Outcome::Failed(e) if said.is_none() => bail!(e),
        shazam::Outcome::Failed(_) => None,
    };
    let (title, artist, by) = match heard {
        Some(h) => h,
        None => {
            let said = said.map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| anyhow!("Shazam doesn't know this one"))?;
            let (artist, title) = said.split_once(" - ").unwrap_or(("", said));
            (title.trim().to_string(), artist.trim().to_string(), "the station")
        }
    };
    let song = find_song(&artist, &title);
    Ok(Identified { title, artist, by, song })
}

/// The song on YouTube Music, when its first results include it by that artist.
fn find_song(artist: &str, title: &str) -> Option<OnlineItem> {
    let query = format!("{artist} {title}");
    let results = youtube::search(query.trim(), "song", None).ok()?;
    // "Steezy Prime & Spaniel Mac": the first of them is enough.
    let first = artist.split([',', '&']).next().unwrap_or(artist).split(" feat").next().unwrap_or(artist);
    let want = crate::lookup::artist_keys(first.trim()).1;
    let (want_title, _) = crate::lookup::title_key(title);
    let pick = results
        .iter()
        .find(|r| crate::lookup::title_key(&r.title).0 == want_title && (want.is_empty() || r.artists.iter().any(|a| crate::lookup::artist_keys(a).1 == want)))
        .or_else(|| results.iter().find(|r| want.is_empty() || r.artists.iter().any(|a| crate::lookup::artist_keys(a).1 == want)))?;
    Some(crate::ytplaylists::online_item(pick.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn youtube_links() {
        assert!(is_youtube("https://music.youtube.com/watch?v=dQw4w9WgXcQ&list=RDAMVMdQw4w9WgXcQ"));
        assert!(is_youtube("https://youtu.be/jfKfPfyJRdk"));
        assert!(!is_youtube("https://radio.outofbounds.live/listen/out_of_bounds/radio.mp3"));
        assert_eq!(video_id("https://youtu.be/jfKfPfyJRdk?si=x").as_deref(), Some("jfKfPfyJRdk"));
        assert_eq!(video_id("https://www.youtube.com/live/jfKfPfyJRdk?feature=share").as_deref(), Some("jfKfPfyJRdk"));
        assert_eq!(video_id("https://www.youtube.com/watch?v=jfKfPfyJRdk&t=3").as_deref(), Some("jfKfPfyJRdk"));
        assert_eq!(video_id("https://www.youtube.com/@LofiGirl/live"), None);
        assert_eq!(param("https://www.youtube.com/watch?v=a&list=RDAMVMa", "list").as_deref(), Some("RDAMVMa"));
        assert_eq!(host("http://user@Stream.Example.com:8000/live;stream.mp3"), "stream.example.com");
        assert_eq!(live_title("christmas lofi radio 🎄 cozy ambience 2026-12-18 23:33"), "christmas lofi radio 🎄 cozy ambience");
        assert_eq!(live_title("Radio 2000"), "Radio 2000");
    }

    #[test]
    fn stations_in_the_saved_queue() {
        let st = Station { link: "https://a.example/radio.mp3".into(), name: "A".into(), kind: Kind::Stream { url: "https://a.example/radio.mp3".into() }, image: None, art: None };
        let item = crate::player::Item::Station(st.clone());
        let json = serde_json::to_string(&item).unwrap();
        assert_eq!(serde_json::from_str::<crate::player::Item>(&json).unwrap(), item, "{json}");
        let yt = Station { kind: Kind::YouTube { list: "RDAMVMx".into(), video: Some("x".into()) }, ..st };
        let json = serde_json::to_string(&vec![Some(yt.clone()), None]).unwrap();
        assert!(!json.contains("\"art\""), "{json}");
        assert_eq!(serde_json::from_str::<Vec<Option<Station>>>(&json).unwrap(), vec![Some(yt.clone()), None]);
        // A picture of the user's own is kept with the slot.
        let own = Station { art: Some("0123456789abcdef.jpg".into()), ..yt };
        let json = serde_json::to_string(&own).unwrap();
        assert_eq!(serde_json::from_str::<Station>(&json).unwrap(), own, "{json}");
    }

    #[test]
    fn playlists() {
        let pls = "[playlist]\nNumberOfEntries=2\nFile1=http://a.example:8000/stream\nTitle1=A\nFile2=https://b.example/live.aac\n";
        assert_eq!(playlist_entries(pls), vec!["http://a.example:8000/stream", "https://b.example/live.aac"]);
        let m3u = "#EXTM3U\n#EXTINF:-1,Station\nhttps://c.example/radio.mp3\n";
        assert_eq!(playlist_entries(m3u), vec!["https://c.example/radio.mp3"]);
        let xspf = "<track><location>https://d.example/x.ogg?a=1&amp;b=2</location></track>";
        assert_eq!(playlist_entries(xspf), vec!["https://d.example/x.ogg?a=1&b=2"]);
    }

    /// Plays a real station at volume 0 for a few seconds, then asks what's on:
    /// `cargo test live_radio_play -- --ignored --nocapture` (PLAYR_RADIO=<url> for another
    /// station, PLAYR_RADIO_FFMPEG=1 to read it through ffmpeg).
    #[test]
    #[ignore]
    fn live_radio_play() {
        use crate::audio::{AudioEvent, Engine, Source};
        let url = std::env::var("PLAYR_RADIO").unwrap_or_else(|_| "https://radio.outofbounds.live/listen/out_of_bounds/radio.mp3".into());
        let engine = Engine::new(|| {});
        engine.set_ffmpeg(which::which("ffmpeg").ok());
        engine.set_volume(0.0);
        let t = std::time::Instant::now();
        // PLAYR_RADIO_LINK: any link, worked out the way a radio slot does (needs PLAYR_DATA_DIR).
        let (url, ffmpeg) = match std::env::var("PLAYR_RADIO_LINK") {
            Ok(link) => {
                assert!(std::env::var_os("PLAYR_DATA_DIR").is_some(), "use a scratch profile");
                let core = crate::app_state::Core::init().unwrap();
                let st = probe(&core, &link).unwrap();
                println!("{st:?} ({:.1} s)", t.elapsed().as_secs_f64());
                stream_source(&core, &st).unwrap()
            }
            Err(_) => (url, std::env::var_os("PLAYR_RADIO_FFMPEG").is_some()),
        };
        let t = std::time::Instant::now();
        let token = engine.load(Source::Live { url, headers: Vec::new(), ffmpeg }, 0.0, true);
        while engine.recent_secs() < 12.0 && t.elapsed().as_secs() < 40 {
            for e in engine.drain_events() {
                println!("{:.1} s: {e:?}", t.elapsed().as_secs_f64());
                if let AudioEvent::Failed { token: tk, message } = e {
                    assert_ne!(tk, token, "{message}");
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        println!("heard {:.1} s after {:.1} s; on air: {:?}", engine.recent_secs(), t.elapsed().as_secs_f64(), engine.live_title());
        assert!(engine.recent_secs() >= 12.0);
        let (samples, rate) = engine.recent_audio();
        let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        println!("{} samples at {rate} Hz, peak {peak:.2}", samples.len());
        assert!(peak > 0.01, "silence");
        match identify(&samples, rate, engine.live_title().as_deref()) {
            Ok(h) => println!("identified: {} — {} (by {}); on YouTube Music: {:?}", h.artist, h.title, h.by, h.song.map(|s| s.video_id)),
            Err(e) => println!("not identified: {e:#}"),
        }
        // Switching away stops the stream at once.
        let t = std::time::Instant::now();
        engine.stop();
        println!("stopped in {:?}", t.elapsed());
    }

    /// Checks a real station: `cargo test live_radio_probe -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_radio_probe() {
        let st = probe_http("https://radio.outofbounds.live/listen/out_of_bounds/radio.mp3", 0).unwrap().unwrap();
        println!("{st:?}");
        assert!(matches!(st.kind, Kind::Stream { .. }));
    }
}
