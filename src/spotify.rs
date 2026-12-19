//! Spotify playlists, read from the page Spotify shows when a playlist is embedded on a
//! website: no sign-in and no developer key, so anyone can use it, but only for public
//! playlists and only their first 100 songs. Each song is then found on YouTube Music
//! (`ytplaylists::import_spotify`); nothing ever plays from Spotify.

use crate::youtube;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The most songs Spotify's page shows of a playlist.
pub const PAGE_LIMIT: usize = 100;

const NOT_FOUND: &str = "Spotify doesn't show that playlist. Only public playlists can be imported; private ones need a Spotify sign-in.";
const CHANGED: &str = "couldn't read Spotify's page (Spotify may have changed it)";

/// How an imported Spotify playlist is remembered (`yt_playlists.source_id`): Spotify's own URI.
pub fn source_id(playlist: &str) -> String {
    format!("spotify:playlist:{playlist}")
}

/// The Spotify playlist behind a stored source, when it is one.
pub fn from_source(source: &str) -> Option<&str> {
    source.strip_prefix("spotify:playlist:")
}

pub fn playlist_url(playlist: &str) -> String {
    format!("https://open.spotify.com/playlist/{playlist}")
}

/// Whether this looks like a Spotify link at all (to say what's wrong with it).
pub fn is_link(link: &str) -> bool {
    let l = link.trim().to_ascii_lowercase();
    l.starts_with("spotify:") || l.contains("spotify.com/") || l.contains("spotify.link/")
}

/// The playlist ID in a Spotify link ("open.spotify.com/playlist/…", "…/intl-de/playlist/…",
/// "…/embed/playlist/…") or URI ("spotify:playlist:…").
pub fn playlist_id(link: &str) -> Option<String> {
    let link = link.trim();
    let rest = match link.strip_prefix("spotify:playlist:") {
        Some(rest) => rest,
        None if link.contains("open.spotify.com/") || link.contains("play.spotify.com/") => link.split_once("/playlist/")?.1,
        None => return None,
    };
    let id = rest.split(['?', '&', '#', '/', ' ']).next().unwrap_or("");
    (id.len() == 22 && id.chars().all(|c| c.is_ascii_alphanumeric())).then(|| id.to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    /// Spotify's URI for it ("spotify:track:…", or "spotify:local:…" for a file someone added).
    pub uri: String,
    pub title: String,
    pub artists: Vec<String>,
    /// Seconds.
    pub duration: Option<f64>,
}

impl Track {
    pub fn artist(&self) -> String {
        self.artists.join(", ")
    }

    /// "Artist — Title", for lists.
    pub fn label(&self) -> String {
        if self.artists.is_empty() {
            self.title.clone()
        } else {
            format!("{} — {}", self.artist(), self.title)
        }
    }
}

#[derive(Debug, Clone)]
pub struct Playlist {
    pub id: String,
    pub name: String,
    pub tracks: Vec<Track>,
    /// Spotify showed as many songs as it ever does, so there are probably more.
    pub cut: bool,
}

pub fn playlist(id: &str) -> Result<Playlist> {
    let mut resp = youtube::agent()
        .get(&format!("https://open.spotify.com/embed/playlist/{id}"))
        .call()
        .context("couldn't reach Spotify")?;
    let status = resp.status().as_u16();
    if status == 404 {
        bail!(NOT_FOUND);
    }
    if !resp.status().is_success() {
        bail!("Spotify answered HTTP {status}");
    }
    let html = resp.body_mut().with_config().limit(8 * 1024 * 1024).read_to_string()?;
    parse(id, &html)
}

/// The page carries the playlist as JSON for its own script.
fn parse(id: &str, html: &str) -> Result<Playlist> {
    let tag = html.find("id=\"__NEXT_DATA__\"").context(CHANGED)?;
    let start = tag + html[tag..].find('>').context(CHANGED)? + 1;
    let end = start + html[start..].find("</script>").context(CHANGED)?;
    let v: Value = serde_json::from_str(&html[start..end]).context(CHANGED)?;
    let props = &v["props"]["pageProps"];
    if props["status"].as_i64() == Some(404) {
        bail!(NOT_FOUND);
    }
    let entity = &props["state"]["data"]["entity"];
    let list = entity["trackList"].as_array().context(CHANGED)?;
    Ok(Playlist {
        id: id.to_string(),
        name: entity["name"].as_str().or(entity["title"].as_str()).unwrap_or("").trim().to_string(),
        tracks: list.iter().filter_map(track).collect(),
        cut: list.len() >= PAGE_LIMIT,
    })
}

fn track(t: &Value) -> Option<Track> {
    let uri = t["uri"].as_str()?;
    // Podcast episodes have no song to find.
    if uri.starts_with("spotify:episode:") || t["entityType"].as_str() == Some("episode") {
        return None;
    }
    let title = t["title"].as_str()?.trim();
    if title.is_empty() {
        return None;
    }
    // The artists come as one line, "A,\u{a0}B" (a plain ", " can be part of a name: "Tyler, The Creator").
    let artists = t["subtitle"].as_str().unwrap_or("").split(",\u{a0}").map(|a| a.trim().to_string()).filter(|a| !a.is_empty()).collect();
    Some(Track {
        uri: uri.to_string(),
        title: title.to_string(),
        artists,
        duration: t["duration"].as_f64().filter(|d| *d > 0.0).map(|ms| ms / 1000.0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlist_ids_from_links() {
        let id = Some("37i9dQZF1DXcBWIGoYBM5M".to_string());
        assert_eq!(playlist_id("https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M?si=1a2b3c"), id);
        assert_eq!(playlist_id("https://open.spotify.com/intl-de/playlist/37i9dQZF1DXcBWIGoYBM5M"), id);
        assert_eq!(playlist_id("https://open.spotify.com/embed/playlist/37i9dQZF1DXcBWIGoYBM5M?utm_source=generator"), id);
        assert_eq!(playlist_id(" spotify:playlist:37i9dQZF1DXcBWIGoYBM5M "), id);
        assert_eq!(playlist_id("https://open.spotify.com/album/4LH4d3cOWNNsVw41Gqt2kv"), None);
        assert_eq!(playlist_id("https://music.youtube.com/playlist?list=PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI"), None);
        assert!(is_link("https://open.spotify.com/album/4LH4d3cOWNNsVw41Gqt2kv"));
        assert!(!is_link("https://music.youtube.com/playlist?list=PL123"));
    }

    #[test]
    fn reads_the_embedded_list() {
        let html = r#"<html><script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{"state":{"data":{"entity":{
            "name":"Mix","trackList":[
              {"uri":"spotify:track:a","title":"BbY WOW","subtitle":"KAROL G, Judeline","duration":225834,"entityType":"track"},
              {"uri":"spotify:track:b","title":"Yonkers","subtitle":"Tyler, The Creator","duration":249000,"entityType":"track"},
              {"uri":"spotify:episode:c","title":"A podcast","subtitle":"Someone","duration":3600000,"entityType":"episode"}
            ]}}}}}}</script></html>"#;
        let p = parse("x", html).unwrap();
        assert_eq!(p.name, "Mix");
        assert!(!p.cut);
        assert_eq!(p.tracks.len(), 2);
        assert_eq!(p.tracks[0].artists, ["KAROL G", "Judeline"]);
        assert_eq!(p.tracks[1].artists, ["Tyler, The Creator"]);
        assert_eq!(p.tracks[0].duration, Some(225.834));
        let missing = r#"<script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{"status":404}}}</script>"#;
        assert!(parse("x", missing).unwrap_err().to_string().contains("public"));
    }

    /// `cargo test live_spotify -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_spotify() {
        let p = playlist("37i9dQZF1DXcBWIGoYBM5M").unwrap();
        println!("{}: {} songs, cut {}", p.name, p.tracks.len(), p.cut);
        for t in p.tracks.iter().take(5) {
            println!("  {} ({:?})", t.label(), t.duration);
        }
        assert!(p.tracks.len() >= 20 && p.tracks.iter().all(|t| !t.artists.is_empty()));
        // Long playlists stop at 100.
        assert!(playlist("37i9dQZF1DWXRqgorJj26U").unwrap().cut);
        assert!(playlist("0000000000000000000000").unwrap_err().to_string().contains("public"));
    }
}
