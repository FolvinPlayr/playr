//! Mixes n' Radio: Playr's own mixes, made from the songs you have with some from YouTube Music
//! thrown in. Four genres and four bands are picked at random (leaning towards what you have
//! and play). How much of a mix is new to you follows how much of that genre or band you have
//! saved: a genre you have hundreds of songs of gets a few new ones, one you have a single
//! song of is nearly all new. The new songs come from the band itself (songs you don't have)
//! and from the bands YouTube Music says its fans also like.
//!
//! Mixes stay exactly as they are until the user asks for new ones.

use crate::app_state::Core;
use crate::model::{norm, Library};
use crate::player::{fastrand_f64, Item, OnlineItem};
use crate::youtube::{self, ArtistPage};
use crate::{db, naming, util, ytplaylists};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

pub const GENRE_MIXES: usize = 4;
pub const BAND_MIXES: usize = 4;
/// Songs in a mix.
const LENGTH: usize = 30;
/// With this many songs of a genre / band saved, half its mix is yours.
const HALF_AT: f64 = 15.0;
/// New songs in a mix at least, however much you have.
const MIN_NEW: usize = 3;
/// A band's songs in a genre mix at most.
const PER_BAND: usize = 5;
const KV: &str = "mixes";
/// Artist pages are asked for again after this long.
const PAGE_MAX_AGE: i64 = 30 * 86400;
/// A band YouTube Music didn't know is looked for again after this long.
const MISS_MAX_AGE: i64 = 86400;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MixKind {
    Genre,
    Band,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mix {
    pub kind: MixKind,
    /// The genre's key ("metal") or the band's key.
    pub key: String,
    /// "Metal", "Powerwolf"
    pub name: String,
    pub items: Vec<Item>,
    /// Songs of this genre / band you have saved (files, and online songs in your playlists).
    pub saved: usize,
    /// New songs it should get from YouTube Music.
    pub wanted_new: usize,
    /// Video ids of the songs that are new to you.
    #[serde(default)]
    pub new_ids: Vec<String>,
    /// Its new songs are still to be looked for.
    pub finding: bool,
    /// Why they couldn't be found.
    pub note: Option<String>,
    /// The user asked to look for them again: bands YouTube Music didn't know are looked for
    /// again too.
    #[serde(skip)]
    pub look_again: bool,
}

impl Mix {
    pub fn id(&self) -> String {
        format!("{}:{}", if self.kind == MixKind::Genre { "g" } else { "b" }, self.key)
    }

    pub fn title(&self) -> String {
        format!("{} mix", self.name)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mixes {
    pub made_at: i64,
    pub genres: Vec<Mix>,
    pub bands: Vec<Mix>,
}

impl Mixes {
    pub fn all(&self) -> impl Iterator<Item = &Mix> {
        self.genres.iter().chain(self.bands.iter())
    }

    pub fn get(&self, id: &str) -> Option<&Mix> {
        self.all().find(|m| m.id() == id)
    }

    /// Puts a mix back after its new songs were found (if it's still one of these).
    pub fn replace(&mut self, mix: Mix) -> bool {
        let id = mix.id();
        match self.genres.iter_mut().chain(self.bands.iter_mut()).find(|m| m.id() == id) {
            Some(slot) => {
                *slot = mix;
                true
            }
            None => false,
        }
    }
}

pub fn load(core: &Core) -> Option<Mixes> {
    db::kv_get(&core.db.lock(), KV).ok().flatten().and_then(|j| serde_json::from_str(&j).ok())
}

pub fn save(core: &Core, mixes: &Mixes) -> Result<()> {
    db::kv_set(&core.db.lock(), KV, &serde_json::to_string(mixes)?)
}

// ---------------------------------------------------------------------------------------------
// Genres

/// A genre tag's key and how it's shown: "Hip-Hop/Rap" and "hip hop" are one genre; tags that
/// say nothing ("Music", "Other") are none.
pub fn genre_key(raw: &str) -> Option<(String, String)> {
    let first = raw.split([';', '/', ',', '|']).next()?.trim();
    let key: String = norm(&first.replace('&', " and "))
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if key.is_empty() || key.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let junk = ["music", "other", "others", "unknown", "misc", "miscellaneous", "genre", "none", "worldwide", "general", "default", "various", "unclassifiable"];
    if junk.contains(&key.as_str()) {
        return None;
    }
    let alias = match key.as_str() {
        "hiphop" | "hip hop" | "rap" | "hip hop rap" => Some(("hip hop", "Hip-Hop")),
        "kpop" | "k pop" => Some(("k pop", "K-Pop")),
        "jpop" | "j pop" => Some(("j pop", "J-Pop")),
        "jrock" | "j rock" => Some(("j rock", "J-Rock")),
        "rnb" | "r and b" | "rhythm and blues" => Some(("r and b", "R&B")),
        "electronica" | "edm" | "electronic dance" | "electro" => Some(("electronic", "Electronic")),
        "soundtracks" | "ost" | "original soundtrack" | "film soundtrack" | "score" => Some(("soundtrack", "Soundtrack")),
        _ => None,
    };
    Some(match alias {
        Some((k, d)) => (k.to_string(), d.to_string()),
        None => (key, first.to_string()),
    })
}

// ---------------------------------------------------------------------------------------------
// What you have

struct Saved {
    item: Item,
    band: String,
    genre: Option<String>,
    /// How keen to pick it: liked songs more, ones played in the last days less.
    weight: f64,
}

struct Inventory {
    songs: Vec<Saved>,
    /// genre key → how it's shown (its most common spelling).
    genre_names: HashMap<String, String>,
    /// Video ids and song keys (`ytplaylists::song_key`) you have, to keep them out of the new
    /// songs.
    have_videos: HashSet<String>,
    have_keys: HashSet<String>,
}

impl Inventory {
    fn new(lib: &Library) -> Inventory {
        let now = util::now();
        // A song without a genre tag gets its band's most common one.
        let mut spellings: HashMap<String, HashMap<String, usize>> = HashMap::new();
        let mut band_votes: HashMap<&str, HashMap<String, usize>> = HashMap::new();
        for t in lib.tracks() {
            if let Some((k, shown)) = t.genre.as_deref().and_then(genre_key) {
                *spellings.entry(k.clone()).or_default().entry(shown).or_default() += 1;
                *band_votes.entry(t.band_key.as_str()).or_default().entry(k).or_default() += 1;
            }
        }
        let band_genre: HashMap<&str, String> = band_votes
            .into_iter()
            .filter_map(|(b, votes)| votes.into_iter().max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0))).map(|(g, _)| (b, g)))
            .collect();
        let genre_names = spellings
            .into_iter()
            .filter_map(|(k, names)| names.into_iter().max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0))).map(|(n, _)| (k, n)))
            .collect();
        let mut songs = Vec::new();
        for t in lib.tracks() {
            let genre = t.genre.as_deref().and_then(genre_key).map(|g| g.0).or_else(|| band_genre.get(t.band_key.as_str()).cloned());
            let mut weight = (t.stats.rating / 3.0).powi(2).max(0.05);
            if t.stats.last_played.is_some_and(|at| now - at < 3 * 86400) {
                weight *= 0.35;
            }
            songs.push(Saved { item: Item::Local { id: t.id }, band: t.band_key.clone(), genre, weight });
        }
        // Online songs in your playlists count as saved too (when you don't have their file).
        let mut have_videos: HashSet<String> = lib.snap.yt_links.keys().cloned().collect();
        let mut have_keys: HashSet<String> = lib.snap.by_song.keys().map(|k| k.rsplit_once('|').map_or(k.as_str(), |(song, _)| song).to_string()).collect();
        let online = lib.snap.yt_playlists.iter().flat_map(|p| p.items.iter()).chain(lib.snap.my_playlists.iter().flat_map(|p| {
            p.items.iter().filter_map(|i| match i {
                Item::Online(o) => Some(o),
                _ => None,
            })
        }));
        for o in online {
            have_keys.insert(base_key(&o.artist, &o.title));
            if !have_videos.insert(o.video_id.clone()) || lib.snap.local_copy(o).is_some() {
                continue;
            }
            let band = naming::band_key(o.artist.split([',', '&']).next().unwrap_or(&o.artist).trim());
            let genre = band_genre.get(band.as_str()).cloned();
            songs.push(Saved { item: Item::Online(o.clone()), band, genre, weight: 1.0 });
        }
        Inventory { songs, genre_names, have_videos, have_keys }
    }

    fn has(&self, o: &OnlineItem) -> bool {
        self.have_videos.contains(&o.video_id) || self.have_keys.contains(&base_key(&o.artist, &o.title))
    }

    fn of_genre(&self, genre: &str) -> Vec<usize> {
        (0..self.songs.len()).filter(|&i| self.songs[i].genre.as_deref() == Some(genre)).collect()
    }

    fn of_band(&self, band: &str) -> Vec<usize> {
        (0..self.songs.len()).filter(|&i| self.songs[i].band == band).collect()
    }
}

// ---------------------------------------------------------------------------------------------
// Making mixes

/// Picks `k` of `items` at random, each as likely as its weight, none twice.
fn pick<T>(items: Vec<(T, f64)>, k: usize) -> Vec<T> {
    let mut keyed: Vec<(f64, T)> = items.into_iter().map(|(t, w)| (fastrand_f64().powf(1.0 / w.max(1e-6)), t)).collect();
    keyed.sort_by(|a, b| b.0.total_cmp(&a.0));
    keyed.into_iter().take(k).map(|(_, t)| t).collect()
}

/// How many of a mix's songs are new, when `saved` of its genre / band are yours.
fn new_songs(saved: usize) -> usize {
    let yours = (LENGTH as f64 * saved as f64 / (saved as f64 + HALF_AT)).round() as usize;
    let yours = yours.min(saved).min(LENGTH - MIN_NEW);
    LENGTH - yours
}

/// New mixes: genres and bands picked at random, each mix with your songs already in it. Their
/// new songs are found afterwards by `find_new`, one mix at a time. Genres and bands of the
/// mixes before are less likely to come up again.
pub fn plan(lib: &Library, before: Option<&Mixes>) -> Mixes {
    let inv = Inventory::new(lib);
    let was: HashSet<String> = before.map(|m| m.all().map(Mix::id).collect()).unwrap_or_default();
    let again = |id: String| if was.contains(&id) { 0.2 } else { 1.0 };

    let mut genre_count: HashMap<&str, usize> = HashMap::new();
    for s in &inv.songs {
        if let Some(g) = &s.genre {
            *genre_count.entry(g.as_str()).or_default() += 1;
        }
    }
    let genres = pick(genre_count.iter().map(|(g, n)| (g.to_string(), (*n as f64).sqrt() * again(format!("g:{g}")))).collect(), GENRE_MIXES);
    let mut band_count: HashMap<&str, usize> = HashMap::new();
    for s in &inv.songs {
        *band_count.entry(s.band.as_str()).or_default() += 1;
    }
    let bands = pick(
        lib.bands
            .iter()
            .filter(|b| !b.unknown && band_count.contains_key(b.key.as_str()))
            .map(|b| (b.key.clone(), (band_count[b.key.as_str()] as f64).sqrt() * (1.0 + (1.0 + b.listens as f64).ln()) * again(format!("b:{}", b.key))))
            .collect(),
        BAND_MIXES,
    );

    let mix = |kind: MixKind, key: String, name: String, pool: Vec<usize>| -> Mix {
        let wanted_new = new_songs(pool.len());
        let mine = pick_yours(&inv, pool.clone(), LENGTH - wanted_new, kind == MixKind::Genre);
        Mix { kind, key, name, items: mine, saved: pool.len(), wanted_new, new_ids: Vec::new(), finding: wanted_new > 0, note: None, look_again: false }
    };
    let genres = genres
        .into_iter()
        .map(|g| {
            let name = inv.genre_names.get(&g).cloned().unwrap_or_else(|| g.clone());
            mix(MixKind::Genre, g.clone(), name, inv.of_genre(&g))
        })
        .collect();
    let bands = bands
        .into_iter()
        .filter_map(|key| {
            let name = lib.band(&key)?.name.clone();
            Some(mix(MixKind::Band, key.clone(), name, inv.of_band(&key)))
        })
        .collect();
    Mixes { made_at: util::now(), genres, bands }
}

/// `n` of your songs from `pool`, liked ones more likely; in a genre mix no band more than
/// `PER_BAND` times (unless there are too few bands to fill it) and never twice in a row when
/// it can be helped.
fn pick_yours(inv: &Inventory, pool: Vec<usize>, n: usize, spread: bool) -> Vec<Item> {
    let ordered = pick(pool.iter().map(|&i| (i, inv.songs[i].weight)).collect(), pool.len());
    let mut per_band: HashMap<&str, usize> = HashMap::new();
    let mut chosen: Vec<usize> = Vec::new();
    let mut left = ordered;
    let mut cap = if spread { PER_BAND } else { usize::MAX };
    while chosen.len() < n && !left.is_empty() {
        left.retain(|&i| {
            let c = per_band.entry(inv.songs[i].band.as_str()).or_default();
            if chosen.len() >= n || *c >= cap {
                return true;
            }
            *c += 1;
            chosen.push(i);
            false
        });
        cap = cap.saturating_add(PER_BAND);
    }
    if spread {
        if cap > 2 * PER_BAND {
            // The songs past the limit came last, all of the same few bands: mixed in.
            chosen = pick(chosen.into_iter().map(|i| (i, 1.0)).collect(), n);
        }
        // Same band twice in a row: swap the second with the next song of another band.
        for k in 1..chosen.len() {
            if inv.songs[chosen[k]].band == inv.songs[chosen[k - 1]].band {
                if let Some(j) = (k + 1..chosen.len()).find(|&j| inv.songs[chosen[j]].band != inv.songs[chosen[k - 1]].band) {
                    chosen.swap(k, j);
                }
            }
        }
    }
    chosen.into_iter().map(|i| inv.songs[i].item.clone()).collect()
}

/// Spreads the new songs evenly through your songs, never first.
fn interleave(mine: Vec<Item>, new: Vec<Item>) -> Vec<Item> {
    if mine.is_empty() || new.is_empty() {
        return mine.into_iter().chain(new).collect();
    }
    let total = mine.len() + new.len();
    let (mut mine, mut new) = (mine.into_iter(), new.into_iter());
    let mut out = Vec::with_capacity(total);
    let mut placed = 0;
    let n = new.len();
    for i in 0..total {
        let due = ((i + 1) * n).div_ceil(total);
        let item = if i > 0 && placed < due { new.next().inspect(|_| placed += 1) } else { None };
        match item.or_else(|| mine.next()).or_else(|| new.next()) {
            Some(it) => out.push(it),
            None => break,
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// New songs from YouTube Music

#[derive(Serialize, Deserialize)]
struct Cached {
    at: i64,
    page: Option<ArtistPage>,
    /// The names it was looked for under (when it wasn't found).
    #[serde(default)]
    tried: Vec<String>,
}

fn pause() {
    std::thread::sleep(Duration::from_millis(150));
}

/// The names to look a band up by on YouTube Music: its name here first, then the artists its
/// songs are tagged with and the names merged into it. A band named after the file names can
/// be called something else there ("ODDWOOD" is The Dread Crew of Oddwood), or be a typo that
/// won a merge ("INFESTED MUSHROOM").
fn lookup_names(lib: &Library, band_key: &str, name: &str) -> Vec<String> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for &i in lib.band(band_key).map(|b| b.tracks.as_slice()).unwrap_or_default() {
        if let Some(a) = lib.tracks()[i].tag_artist.as_deref() {
            *counts.entry(a.trim()).or_default() += 1;
        }
    }
    let mut tags: Vec<(&str, usize)> = counts.into_iter().collect();
    tags.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let mut names = vec![name.to_string()];
    names.extend(tags.iter().map(|(t, _)| t.to_string()));
    // Then each name in them: "Metalocalypse: Dethklok", "SKAI ISYOURGOD & AR".
    for (tag, _) in &tags {
        let parts = tag.split([':', '&', ',', ';', '/']).filter_map(|p| p.split(" feat").next()).map(str::trim);
        names.extend(parts.filter(|p| p.chars().filter(|c| c.is_alphanumeric()).count() >= 4).map(str::to_string));
    }
    names.extend(lib.snap.aliases.iter().filter(|a| naming::band_key(&a.target_name) == band_key).map(|a| a.alias_key.clone()));
    let mut seen = HashSet::new();
    names.retain(|n| {
        let k = naming::band_key(n);
        !k.is_empty() && seen.insert(k)
    });
    names.truncate(4);
    names
}

/// A band's page on YouTube Music (kept for a month), looked for under each of its names in
/// turn. None when YouTube Music knows it by none of them; that is believed for a day, until
/// its names change, or until the user asks to look `again`.
fn band_page(core: &Core, lib: &Library, band_key: &str, name: &str, again: bool) -> Result<Option<ArtistPage>> {
    let kv = format!("ytm_artist:{band_key}");
    let names = lookup_names(lib, band_key, name);
    if let Some(c) = db::kv_get(&core.db.lock(), &kv)?.and_then(|j| serde_json::from_str::<Cached>(&j).ok()) {
        let age = util::now() - c.at;
        match c.page {
            Some(p) if age < PAGE_MAX_AGE => return Ok(Some(p)),
            None if !again && age < MISS_MAX_AGE && c.tried == names => return Ok(None),
            _ => {}
        }
    }
    let mut page = None;
    for n in &names {
        pause();
        if let Some((id, _)) = youtube::find_artist(n)? {
            pause();
            page = Some(youtube::artist_page(&id)?);
            break;
        }
    }
    let _ = db::kv_set(&core.db.lock(), &kv, &json!({ "at": util::now(), "page": page, "tried": names }).to_string());
    if let Some(p) = &page {
        let _ = db::kv_set(&core.db.lock(), &format!("ytm_channel:{}", p.channel_id), &json!({ "at": util::now(), "page": p }).to_string());
    }
    Ok(page)
}

/// An artist's page by its channel (kept for a month).
fn channel_page(core: &Core, channel_id: &str) -> Result<ArtistPage> {
    let kv = format!("ytm_channel:{channel_id}");
    if let Some(c) = db::kv_get(&core.db.lock(), &kv)?.and_then(|j| serde_json::from_str::<Cached>(&j).ok()) {
        if let (true, Some(p)) = (util::now() - c.at < PAGE_MAX_AGE, c.page) {
            return Ok(p);
        }
    }
    pause();
    let page = youtube::artist_page(channel_id)?;
    let _ = db::kv_set(&core.db.lock(), &kv, &json!({ "at": util::now(), "page": page }).to_string());
    Ok(page)
}

/// A song by its artist and title, any version of it ("Seminole Wind" and "Seminole Wind
/// (Re-Recorded)" are one song here).
fn base_key(artist: &str, title: &str) -> String {
    let key = ytplaylists::song_key(artist, title);
    match key.rsplit_once('|') {
        Some((song, _)) => song.to_string(),
        None => key,
    }
}

/// A song worth adding: not yours already in any version, not in the mix already, not a
/// 1-hour compilation.
fn fresh(inv: &Inventory, taken: &mut HashSet<String>, o: &OnlineItem) -> bool {
    let len_ok = o.duration.is_none_or(|d| (60.0..=720.0).contains(&d));
    len_ok && !inv.has(o) && taken.insert(o.video_id.clone()) && taken.insert(base_key(&o.artist, &o.title))
}

/// Finds a mix's new songs and spreads them through it. A band's mix gets about half songs of
/// the band you don't have, half from bands its fans also like; a genre's mix gets songs from
/// the bands that fans of a few of its bands also like, two of each at most. What those can't
/// fill comes from YouTube Music's radio.
pub fn find_new(core: &Core, lib: &Library, mut mix: Mix) -> Mix {
    mix.finding = false;
    let again = std::mem::take(&mut mix.look_again);
    let want = mix.wanted_new.saturating_sub(mix.new_ids.len());
    if want == 0 {
        return mix;
    }
    let inv = Inventory::new(lib);
    let mut taken: HashSet<String> = HashSet::new();
    for i in &mix.items {
        match i {
            Item::Online(o) => {
                taken.insert(o.video_id.clone());
                taken.insert(base_key(&o.artist, &o.title));
            }
            Item::Local { id } => {
                if let Some(t) = lib.track(*id) {
                    taken.insert(base_key(&t.band, &t.title));
                }
            }
            Item::Station(_) => {}
        }
    }
    match new_for(core, lib, &inv, &mix, want, &mut taken, again) {
        Ok(new) => {
            if new.len() < want {
                mix.note = Some(if new.is_empty() { "YouTube Music had no new songs for this one".into() } else { format!("Only {} new songs were found", new.len()) });
            } else {
                mix.note = None;
            }
            mix.new_ids.extend(new.iter().map(|o| o.video_id.clone()));
            let mine: Vec<Item> = std::mem::take(&mut mix.items);
            mix.items = interleave(mine, new.into_iter().map(Item::Online).collect());
        }
        Err(e) => mix.note = Some(format!("Couldn't reach YouTube Music ({e:#})")),
    }
    mix
}

/// A mix's new songs. `again`: bands YouTube Music didn't know lately are looked for again.
fn new_for(core: &Core, lib: &Library, inv: &Inventory, mix: &Mix, want: usize, taken: &mut HashSet<String>, again: bool) -> Result<Vec<OnlineItem>> {
    // The bands it starts from: the band, or a few of the genre's (the ones you play more first).
    let seeds: Vec<(String, String)> = match mix.kind {
        MixKind::Band => vec![(mix.key.clone(), mix.name.clone())],
        MixKind::Genre => {
            let mut counts: HashMap<&str, f64> = HashMap::new();
            for i in inv.of_genre(&mix.key) {
                *counts.entry(inv.songs[i].band.as_str()).or_default() += inv.songs[i].weight;
            }
            let bands: Vec<(String, f64)> = counts.into_iter().filter(|(b, _)| !b.is_empty()).map(|(b, w)| (b.to_string(), w)).collect();
            pick(bands, 3)
                .into_iter()
                .filter_map(|key| {
                    let name = lib.band(&key).map(|b| b.name.clone()).or_else(|| {
                        // A band you only have online songs of.
                        inv.songs.iter().find_map(|s| match &s.item {
                            Item::Online(o) if s.band == key => Some(o.artist.clone()),
                            _ => None,
                        })
                    })?;
                    Some((key, name))
                })
                .collect()
        }
    };
    let mut seed_pages = Vec::new();
    let mut last_err = None;
    for (key, name) in &seeds {
        match band_page(core, lib, key, name, again) {
            Ok(Some(p)) => seed_pages.push(p),
            Ok(None) => {}
            Err(e) => last_err = Some(e),
        }
    }
    if let (true, Some(e)) = (seed_pages.is_empty(), last_err) {
        return Err(e);
    }

    let mut own: Vec<OnlineItem> = Vec::new();
    for p in &seed_pages {
        own.extend(p.top.iter().filter(|o| fresh(inv, taken, o)).cloned());
    }
    if mix.kind == MixKind::Band && own.len() < want.div_ceil(2) {
        // More of the band than its top five: the "See all" list.
        if let Some(list) = seed_pages.first().and_then(|p| p.songs_list.clone()) {
            pause();
            if let Ok(all) = youtube::browse_playlist(&list) {
                own.extend(all.songs.into_iter().map(|(r, _)| ytplaylists::online_item(r)).filter(|o| fresh(inv, taken, o)));
            }
        }
    }
    let own_share = match mix.kind {
        MixKind::Band => want.div_ceil(2),
        // Songs of the genre's own bands that you don't have: a few.
        MixKind::Genre => (want / 4).max(1),
    };

    // Bands their fans also like, in random order, two songs each at most.
    let mut related: Vec<(String, String)> = Vec::new();
    let mut seen: HashSet<String> = seed_pages.iter().map(|p| p.channel_id.clone()).collect();
    for p in &seed_pages {
        for (name, id) in &p.related {
            if seen.insert(id.clone()) {
                related.push((name.clone(), id.clone()));
            }
        }
    }
    let related: Vec<(String, String)> = pick(related.into_iter().map(|r| (r, 1.0)).collect(), usize::MAX);
    let mut from_related: Vec<OnlineItem> = Vec::new();
    let related_want = want.saturating_sub(own_share.min(own.len()));
    for (_, id) in related {
        if from_related.len() >= related_want {
            break;
        }
        let Ok(page) = channel_page(core, &id) else { continue };
        let songs: Vec<OnlineItem> = page.top.into_iter().filter(|o| fresh(inv, taken, o)).collect();
        from_related.extend(pick(songs.into_iter().map(|o| (o, 1.0)).collect(), 2));
    }
    from_related.truncate(related_want);
    let own_n = want.saturating_sub(from_related.len()).min(own.len());
    let own = pick(own.into_iter().map(|o| (o, 1.0)).collect(), own_n);
    // Mixed together, so the band's own songs don't come all at once.
    let mut new: Vec<(OnlineItem, f64)> = own.into_iter().chain(from_related).map(|o| (o, 1.0)).collect();
    new.truncate(want);
    let mut new = pick(new, want);
    if new.len() < want {
        // Too few (or YouTube Music has no page for the band under any of its names): the rest
        // from YouTube Music's radio of one of the new songs, or of one of yours.
        let seed = new.first().map(|o| o.video_id.clone()).or_else(|| seeds.iter().find_map(|(key, _)| seed_video(lib, inv, key)));
        if let Some(seed) = seed {
            new.extend(from_radio(inv, taken, &seed, want - new.len()));
        }
    }
    Ok(new)
}

/// One of your songs by a band as a YouTube video, to start a radio from: an online one as it
/// is, a file by its YouTube link or by looking it up on YouTube Music (the top hit when none
/// has its title, as with an untagged "THE PROMISED NEVERLAND 1").
fn seed_video(lib: &Library, inv: &Inventory, band_key: &str) -> Option<String> {
    let mine = inv.of_band(band_key);
    let ordered = pick(mine.iter().map(|&i| (i, inv.songs[i].weight)).collect(), mine.len());
    for &i in &ordered {
        if let Item::Online(o) = &inv.songs[i].item {
            return Some(o.video_id.clone());
        }
    }
    let mut top = None;
    for &i in ordered.iter().take(3) {
        let Item::Local { id } = inv.songs[i].item else { continue };
        let Some(t) = lib.track(id) else { continue };
        if let Some((video, _)) = lib.snap.yt_links.iter().find(|(_, &track)| track == id) {
            return Some(video.clone());
        }
        let artist = t.tag_artist.as_deref().unwrap_or(&t.band);
        let title = t.tag_title.as_deref().unwrap_or(&t.title);
        let want = naming::band_key(title);
        pause();
        let Ok(found) = youtube::search(&format!("{artist} {title}"), "song", None) else { continue };
        top = top.or_else(|| found.first().map(|r| r.video_id.clone()));
        // The song itself, not just something by that name's artist.
        let hit = found.into_iter().find(|r| {
            let got = naming::band_key(&r.title);
            !want.is_empty() && !got.is_empty() && (got.contains(&want) || want.contains(&got))
        });
        if let Some(r) = hit {
            return Some(r.video_id);
        }
    }
    top
}

/// Up to `n` songs new to you from YouTube Music's radio of a video.
fn from_radio(inv: &Inventory, taken: &mut HashSet<String>, seed: &str, n: usize) -> Vec<OnlineItem> {
    pause();
    match youtube::radio(&format!("RDAMVM{seed}"), Some(seed), None) {
        Ok((songs, _)) => songs.into_iter().map(ytplaylists::online_item).filter(|o| fresh(inv, taken, o)).take(n).collect(),
        Err(_) => Vec::new(),
    }
}

/// Songs a mix goes on with at a time.
const MORE: usize = 20;
/// One of your songs comes up again in a mix after this many others at the earliest; until
/// then new songs take its place.
const REST: usize = 60;

/// More songs for a mix, so it goes on without end (in the queue while it plays, on its page
/// when scrolled down): made the way the mix was (the same share of yours and new), leaving
/// out the songs in `queued`. When your songs have all come up, more new ones fill in for them.
/// The mix itself stays as it is. A mix that New mixes replaced
/// goes on too, as its id says what it was ("g:metal", "b:powerwolf").
pub fn more(core: &Core, lib: &Library, id: &str, queued: &[Item]) -> Result<Vec<Item>> {
    let (kind, key) = match id.split_once(':') {
        Some(("g", k)) => (MixKind::Genre, k.to_string()),
        Some(("b", k)) => (MixKind::Band, k.to_string()),
        _ => anyhow::bail!("not a mix: {id}"),
    };
    let inv = Inventory::new(lib);
    let pool = match kind {
        MixKind::Genre => inv.of_genre(&key),
        MixKind::Band => inv.of_band(&key),
    };
    let name = match kind {
        MixKind::Genre => inv.genre_names.get(&key).cloned().unwrap_or_else(|| key.clone()),
        MixKind::Band => lib.band(&key).map(|b| b.name.clone()).unwrap_or_else(|| key.clone()),
    };
    let new_share = new_songs(pool.len()) as f64 / LENGTH as f64;
    let new_at_least = ((MORE as f64 * new_share).round() as usize).clamp(1, MORE);

    // Yours: the ones that haven't come up yet, then the ones that came up long enough ago.
    let in_queue = |s: &Saved| queued.iter().rposition(|q| *q == s.item);
    let mut mine_pool: Vec<usize> = Vec::new();
    let mut heard: Vec<(usize, usize)> = Vec::new();
    for &i in &pool {
        match in_queue(&inv.songs[i]) {
            Some(at) => heard.push((at, i)),
            None => mine_pool.push(i),
        }
    }
    heard.sort();
    let want_mine = MORE - new_at_least;
    if mine_pool.len() < want_mine {
        let short = want_mine - mine_pool.len();
        mine_pool.extend(heard.iter().filter(|(at, _)| at + REST <= queued.len()).map(|(_, i)| *i).take(short));
    }
    let mut mine = pick_yours(&inv, mine_pool, want_mine, kind == MixKind::Genre);
    let want_new = MORE - mine.len();

    // New: from the same bands and the bands their fans like; when those are used up, YouTube
    // Music's radio from the newest of the mix's online songs.
    let mut taken: HashSet<String> = HashSet::new();
    for i in queued.iter().chain(mine.iter()) {
        match i {
            Item::Online(o) => {
                taken.insert(o.video_id.clone());
                taken.insert(base_key(&o.artist, &o.title));
            }
            Item::Local { id } => {
                if let Some(t) = lib.track(*id) {
                    taken.insert(base_key(&t.band, &t.title));
                }
            }
            Item::Station(_) => {}
        }
    }
    let stub = Mix { kind, key, name, items: Vec::new(), saved: pool.len(), wanted_new: want_new, new_ids: Vec::new(), finding: false, note: None, look_again: false };
    let mut new = new_for(core, lib, &inv, &stub, want_new, &mut taken, false).unwrap_or_default();
    if new.len() < want_new {
        let seed = new.last().map(|o| o.video_id.clone()).or_else(|| {
            queued.iter().rev().find_map(|q| match q {
                Item::Online(o) => Some(o.video_id.clone()),
                _ => None,
            })
        });
        if let Some(seed) = seed {
            new.extend(from_radio(&inv, &mut taken, &seed, want_new - new.len()));
        }
    }
    // Not enough new ones (offline, say): your songs again, the longest ago first.
    let short = MORE.saturating_sub(mine.len() + new.len());
    let again: Vec<Item> = heard.into_iter().map(|(_, i)| inv.songs[i].item.clone()).filter(|i| !mine.contains(i)).take(short).collect();
    mine.extend(again);
    Ok(interleave(mine, new.into_iter().map(Item::Online).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn genres() {
        assert_eq!(genre_key("Hip-Hop/Rap"), Some(("hip hop".into(), "Hip-Hop".into())));
        assert_eq!(genre_key("K-Pop").map(|g| g.0), Some("k pop".into()));
        assert_eq!(genre_key(" Metal "), Some(("metal".into(), "Metal".into())));
        assert_eq!(genre_key("Hard Rock").map(|g| g.0), Some("hard rock".into()));
        assert_eq!(genre_key("Rock & Roll").map(|g| g.0), Some("rock and roll".into()));
        assert_eq!(genre_key("Music"), None);
        assert_eq!(genre_key("17"), None);
        assert_eq!(genre_key(""), None);
    }

    #[test]
    fn more_saved_means_fewer_new() {
        assert_eq!(new_songs(494), MIN_NEW);
        assert_eq!(new_songs(31), 10);
        assert_eq!(new_songs(6), 24);
        assert_eq!(new_songs(1), 29);
        assert_eq!(new_songs(0), LENGTH);
    }

    #[test]
    fn new_songs_are_spread_out() {
        let mine: Vec<Item> = (0..6).map(|id| Item::Local { id }).collect();
        let new: Vec<Item> = (0..3)
            .map(|i| Item::Online(OnlineItem { video_id: format!("v{i}"), title: String::new(), artist: String::new(), album: None, duration: None, thumbnail: None, thumbnail_large: None }))
            .collect();
        let out = interleave(mine, new);
        let kinds: String = out.iter().map(|i| if matches!(i, Item::Local { .. }) { 'L' } else { 'N' }).collect();
        assert_eq!(kinds.len(), 9);
        assert!(kinds.starts_with('L'));
        assert!(!kinds.contains("NN"), "{kinds}");
        assert_eq!(interleave(Vec::new(), vec![Item::Local { id: 1 }]).len(), 1);
    }

    /// Makes mixes from a copied profile and finds the new songs of one genre mix and one band
    /// mix (about 20 YouTube Music requests):
    /// `PLAYR_DATA_DIR=<copy> cargo test live_mixes -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_mixes() {
        assert!(std::env::var_os("PLAYR_DATA_DIR").is_some(), "use a copied profile");
        let core = crate::app_state::Core::init().unwrap();
        crate::library::refresh(&core).unwrap();
        let lib = Library::new(core.snapshot.read().clone());
        let made = plan(&lib, None);
        for m in made.all() {
            println!("{:<28} {:>4} saved  {:>2} yours  {:>2} to find", m.title(), m.saved, m.items.len(), m.wanted_new);
        }
        for mix in [made.genres.first(), made.bands.first()].into_iter().flatten() {
            let t = std::time::Instant::now();
            let done = find_new(&core, &lib, mix.clone());
            println!("\n{} ({:.1} s, note: {:?})", done.title(), t.elapsed().as_secs_f64(), done.note);
            for item in &done.items {
                match item {
                    Item::Local { id } => {
                        let t = lib.track(*id).unwrap();
                        println!("      {} — {}", t.band, t.title);
                    }
                    Item::Online(o) => println!("  NEW {} — {}", o.artist, o.title),
                    Item::Station(_) => {}
                }
            }
            println!("  → {} new of {} wanted", done.new_ids.len(), mix.wanted_new);
            assert_eq!(done.items.len(), mix.items.len() + done.new_ids.len());
        }
    }

    /// Looks up the bands YouTube Music didn't know last time, under all their names, and fills
    /// a band mix of the first one:
    /// `PLAYR_DATA_DIR=<copy> cargo test live_lookup -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_lookup() {
        assert!(std::env::var_os("PLAYR_DATA_DIR").is_some(), "use a copied profile");
        let core = crate::app_state::Core::init().unwrap();
        crate::library::refresh(&core).unwrap();
        let lib = Library::new(core.snapshot.read().clone());
        let missed: Vec<String> = {
            let conn = core.db.lock();
            let mut stmt = conn.prepare("SELECT key, value FROM kv WHERE key LIKE 'ytm_artist:%'").unwrap();
            let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).unwrap();
            rows.filter_map(|r| r.ok())
                .filter(|(_, v)| serde_json::from_str::<Cached>(v).is_ok_and(|c| c.page.is_none()))
                .map(|(k, _)| k.trim_start_matches("ytm_artist:").to_string())
                .collect()
        };
        for key in &missed {
            let Some(band) = lib.band(key) else { continue };
            let names = lookup_names(&lib, key, &band.name);
            let page = band_page(&core, &lib, key, &band.name, true).unwrap();
            println!("{:<22} {:?}\n{:<22} → {}", band.name, names, "", page.map_or("NOT FOUND".into(), |p| format!("{} ({} top, {} related)", p.name, p.top.len(), p.related.len())));
        }
        let inv = Inventory::new(&lib);
        for key in missed.iter().filter(|k| lib.band(k).is_some()) {
            let pool = inv.of_band(key);
            let items = pool.iter().map(|&i| inv.songs[i].item.clone()).collect();
            let name = lib.band(key).unwrap().name.clone();
            let mix = Mix { kind: MixKind::Band, key: key.clone(), name, items, saved: pool.len(), wanted_new: new_songs(pool.len()), new_ids: Vec::new(), finding: true, note: None, look_again: false };
            let done = find_new(&core, &lib, mix);
            println!("\n{}: {} new of {} wanted, note {:?}", done.title(), done.new_ids.len(), done.wanted_new, done.note);
            for o in done.items.iter().filter_map(|i| if let Item::Online(o) = i { Some(o) } else { None }).take(4) {
                println!("  NEW {} — {}", o.artist, o.title);
            }
        }
    }

    /// The profile's own mixes going on past their end, many times over:
    /// `PLAYR_DATA_DIR=<copy> cargo test live_more -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_more() {
        assert!(std::env::var_os("PLAYR_DATA_DIR").is_some(), "use a copied profile");
        let core = crate::app_state::Core::init().unwrap();
        crate::library::refresh(&core).unwrap();
        let lib = Library::new(core.snapshot.read().clone());
        let made = load(&core).unwrap_or_else(|| plan(&lib, None));
        for mix in made.all() {
            let mut queue = mix.items.clone();
            println!("\n{} — {} saved, starts with {}", mix.title(), mix.saved, queue.len());
            for _ in 0..5 {
                let t = std::time::Instant::now();
                let more = more(&core, &lib, &mix.id(), &queue).unwrap();
                let new = more.iter().filter(|i| matches!(i, Item::Online(_))).count();
                let again = more.iter().filter(|i| queue.contains(i)).count();
                let soon = more.iter().filter(|i| queue.iter().rev().take(REST - MORE).any(|q| q == *i)).count();
                println!("  +{} ({} files, {new} online, {again} again, {soon} too soon) in {:.1} s", more.len(), more.len() - new, t.elapsed().as_secs_f64());
                assert_eq!((more.len(), soon), (MORE, 0));
                queue.extend(more);
            }
        }
    }

    #[test]
    fn few_bands_still_fill_a_mix() {
        let song = |id: i64, band: &str| Saved { item: Item::Local { id }, band: band.into(), genre: None, weight: 1.0 };
        // Two bands with 20 songs each, and one with a single song.
        let songs = (0..41).map(|id| song(id, if id == 40 { "C" } else if id % 2 == 0 { "A" } else { "B" })).collect();
        let inv = Inventory { songs, genre_names: HashMap::new(), have_videos: HashSet::new(), have_keys: HashSet::new() };
        let ids = |n: usize| -> HashSet<i64> {
            let got = pick_yours(&inv, (0..41).collect(), n, true);
            assert_eq!(got.len(), n);
            got.iter().map(|i| if let Item::Local { id } = i { *id } else { unreachable!() }).collect()
        };
        assert_eq!(ids(26).len(), 26);
        assert_eq!(ids(41).len(), 41);
        // With enough to go round, no band gets more than its share.
        assert!(ids(10).iter().filter(|&&i| i != 40 && i % 2 == 0).count() <= PER_BAND);
    }

    #[test]
    fn picks_without_repeats() {
        let got = pick((0..10).map(|i| (i, 1.0 + i as f64)).collect(), 4);
        assert_eq!(got.len(), 4);
        assert_eq!(got.iter().collect::<HashSet<_>>().len(), 4);
    }
}
