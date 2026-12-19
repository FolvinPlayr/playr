//! The interface's view of the library: the snapshot plus what's derived from it (bands, their
//! artwork and totals, search text). Rebuilt whenever the library or stats change.

use crate::library::{PlaylistOut, Snapshot, TrackOut};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

pub struct Band {
    pub key: String,
    pub name: String,
    /// Songs whose file name has no band.
    pub unknown: bool,
    /// Indices into `Library::tracks()`.
    pub tracks: Vec<usize>,
    pub duration: f64,
    pub listens: u32,
    pub plays: u32,
    pub skips: u32,
    pub rating: f64,
    /// Up to four songs with band-specific cover art (most listened first).
    pub covers: Vec<i64>,
    pub added_at: i64,
    pub last_played: i64,
}

#[derive(Default)]
pub struct Library {
    pub snap: Arc<Snapshot>,
    pub bands: Vec<Band>,
    pub band_index: HashMap<String, usize>,
    /// Cover hashes shared by songs of 3+ bands: a generic picture, not band art.
    pub generic_covers: HashSet<String>,
    /// Lower-cased "title band album file" per track, for filtering.
    pub search: Vec<String>,
    /// Worked out on first use (both scan every band / song).
    merges: OnceLock<Vec<(String, String)>>,
    songs: OnceLock<HashSet<String>>,
}

/// Lower-case and strip accents (so "motorhead" finds "Motörhead").
pub fn norm(s: &str) -> String {
    s.chars()
        .flat_map(|c| c.to_lowercase())
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' | 'ā' => 'a',
            'é' | 'è' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' => 'e',
            'í' | 'ì' | 'î' | 'ï' | 'ī' => 'i',
            'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'ø' | 'ō' => 'o',
            'ú' | 'ù' | 'û' | 'ü' | 'ū' => 'u',
            'ý' | 'ÿ' => 'y',
            'ñ' => 'n',
            'ç' => 'c',
            'ё' => 'е',
            other => other,
        })
        .collect()
}

impl Library {
    pub fn new(snap: Arc<Snapshot>) -> Library {
        let mut lib = Library { snap, ..Default::default() };
        lib.search = lib.snap.tracks.iter().map(|t| norm(&format!("{} {} {} {}", t.title, t.band, t.album.as_deref().unwrap_or(""), t.file_name))).collect();
        lib.compute_bands();
        lib
    }

    /// Swaps in a snapshot whose only change is song stats (keeps the search text).
    pub fn with_stats(&self, snap: Arc<Snapshot>) -> Library {
        if snap.tracks.len() != self.snap.tracks.len() {
            return Library::new(snap);
        }
        let mut lib = Library { snap, search: self.search.clone(), ..Default::default() };
        lib.compute_bands();
        lib
    }

    pub fn tracks(&self) -> &[TrackOut] {
        &self.snap.tracks
    }

    pub fn track(&self, id: i64) -> Option<&TrackOut> {
        self.snap.index.get(&id).map(|&i| &self.snap.tracks[i])
    }

    pub fn index_of(&self, id: i64) -> Option<usize> {
        self.snap.index.get(&id).copied()
    }

    pub fn band(&self, key: &str) -> Option<&Band> {
        self.band_index.get(key).map(|&i| &self.bands[i])
    }

    pub fn playlist(&self, id: i64) -> Option<&PlaylistOut> {
        self.snap.playlists.iter().find(|p| p.id == id)
    }

    pub fn band_ids(&self, key: &str) -> Vec<i64> {
        self.band(key).map(|b| b.tracks.iter().map(|&i| self.snap.tracks[i].id).collect()).unwrap_or_default()
    }

    pub fn all_ids(&self) -> Vec<i64> {
        self.snap.tracks.iter().map(|t| t.id).collect()
    }

    fn compute_bands(&mut self) {
        let tracks = &self.snap.tracks;
        let mut cover_bands: HashMap<&str, HashSet<&str>> = HashMap::new();
        for t in tracks {
            if let Some(h) = &t.cover_hash {
                cover_bands.entry(h).or_default().insert(&t.band_key);
            }
        }
        self.generic_covers = cover_bands.into_iter().filter(|(_, b)| b.len() >= 3).map(|(h, _)| h.to_string()).collect();

        let mut bands: Vec<Band> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        for (i, t) in tracks.iter().enumerate() {
            let bi = *index.entry(t.band_key.clone()).or_insert_with(|| {
                bands.push(Band {
                    key: t.band_key.clone(),
                    name: if t.band.is_empty() { "Other songs".into() } else { t.band.clone() },
                    unknown: t.band_key.is_empty(),
                    tracks: Vec::new(),
                    duration: 0.0,
                    listens: 0,
                    plays: 0,
                    skips: 0,
                    rating: 0.0,
                    covers: Vec::new(),
                    added_at: 0,
                    last_played: 0,
                });
                bands.len() - 1
            });
            let b = &mut bands[bi];
            b.tracks.push(i);
            b.duration += t.duration;
            b.listens += t.stats.listens;
            b.plays += t.stats.plays;
            b.skips += t.stats.skips;
            b.rating += t.stats.rating;
            b.added_at = b.added_at.max(t.added_at);
            b.last_played = b.last_played.max(t.stats.last_played.unwrap_or(0));
        }
        for b in &mut bands {
            b.rating = if b.tracks.is_empty() { 3.0 } else { b.rating / b.tracks.len() as f64 };
            let mut with_cover: Vec<usize> = b
                .tracks
                .iter()
                .copied()
                .filter(|&i| tracks[i].has_cover && !tracks[i].cover_hash.as_ref().is_some_and(|h| self.generic_covers.contains(h)))
                .collect();
            with_cover.sort_by(|&x, &y| {
                let (a, c) = (&tracks[x].stats, &tracks[y].stats);
                c.listens.cmp(&a.listens).then(c.rating.total_cmp(&a.rating))
            });
            let mut seen = HashSet::new();
            b.covers = with_cover
                .into_iter()
                .filter(|&i| tracks[i].cover_hash.as_ref().is_none_or(|h| seen.insert(h.clone())))
                .take(4)
                .map(|i| tracks[i].id)
                .collect();
        }
        bands.sort_by(|a, b| a.unknown.cmp(&b.unknown).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        self.band_index = bands.iter().enumerate().map(|(i, b)| (b.key.clone(), i)).collect();
        self.bands = bands;
    }

    /// Covers for a playlist's picture: band-specific covers of its songs.
    pub fn playlist_covers(&self, pl: &PlaylistOut) -> Vec<i64> {
        pl.track_ids
            .iter()
            .filter_map(|id| self.track(*id))
            .filter(|t| t.has_cover && !t.cover_hash.as_ref().is_some_and(|h| self.generic_covers.contains(h)))
            .take(4)
            .map(|t| t.id)
            .collect()
    }

    /// Band names that look like typos of each other, as (smaller, bigger) band keys.
    pub fn merge_suggestions(&self, dismissed: &HashSet<String>) -> Vec<(String, String)> {
        self.merges
            .get_or_init(|| self.find_merges())
            .iter()
            .filter(|(small, big)| !dismissed.contains(&format!("{small}>{big}")))
            .cloned()
            .collect()
    }

    /// Is there a local song with this band and title? (marks search results "in library")
    pub fn has_song(&self, artist: &str, title: &str) -> bool {
        self.songs
            .get_or_init(|| self.snap.tracks.iter().map(|t| norm(&format!("{} {}", t.band, t.title))).collect())
            .contains(&norm(&format!("{artist} {title}")))
    }

    fn find_merges(&self) -> Vec<(String, String)> {
        let bands: Vec<&Band> = self.bands.iter().filter(|b| !b.unknown).collect();
        let mut out = Vec::new();
        for i in 0..bands.len() {
            for j in i + 1..bands.len() {
                let (a, b) = (bands[i], bands[j]);
                let (ka, kb): (Vec<char>, Vec<char>) = (a.key.chars().collect(), b.key.chars().collect());
                if ka.len().abs_diff(kb.len()) > 2 || ka.len().min(kb.len()) < 5 {
                    continue;
                }
                if ka[0] != kb[0] && ka[ka.len() - 2..] != kb[kb.len() - 2..] {
                    continue;
                }
                let d = levenshtein(&ka, &kb);
                let limit = if ka.len().min(kb.len()) >= 9 { 2 } else { 1 };
                if d == 0 || d > limit {
                    continue;
                }
                let (small, big) = if a.tracks.len() <= b.tracks.len() { (a, b) } else { (b, a) };
                out.push((small.key.clone(), big.key.clone()));
            }
        }
        out.sort_by_key(|(_, big)| std::cmp::Reverse(self.band(big).map(|b| b.tracks.len()).unwrap_or(0)));
        out
    }
}

pub(crate) fn levenshtein(a: &[char], b: &[char]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0; b.len() + 1];
    for i in 1..=a.len() {
        cur[0] = i;
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}
