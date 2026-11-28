// Shared app state + a tiny event bus.
import { api } from './api.js';
import { bandKey, levenshtein } from './util.js';

export const store = {
  settings: {},
  platform: 'windows',
  hasYtdlp: false,
  hasFfmpeg: false,
  tracks: [],
  byId: new Map(),
  playlists: [],
  folders: [],
  aliases: [],
  bands: [],
  bandByKey: new Map(),
  scanning: false,
  loaded: false,
  genericCovers: new Set(),
  jobs: [],
};

const bus = new EventTarget();

export function on(event, fn) {
  const handler = (e) => fn(e.detail);
  bus.addEventListener(event, handler);
  return () => bus.removeEventListener(event, handler);
}

export function emit(event, detail) {
  bus.dispatchEvent(new CustomEvent(event, { detail }));
}

export function setLibrary(snap) {
  store.tracks = snap.tracks;
  store.byId = new Map(snap.tracks.map((t) => [t.id, t]));
  store.playlists = snap.playlists;
  store.folders = snap.folders;
  store.aliases = snap.aliases;
  store.scanning = snap.scanning;
  store.loaded = true;
  computeBands();
  emit('library');
}

export async function reloadLibrary() {
  setLibrary(await api.library());
}

export function computeBands() {
  const map = new Map();
  for (const t of store.tracks) {
    const key = t.bandKey || '';
    let b = map.get(key);
    if (!b) {
      b = {
        key,
        name: t.band || 'Other songs',
        unknown: !key,
        tracks: [],
        duration: 0,
        listens: 0,
        plays: 0,
        skips: 0,
        ratingSum: 0,
        covers: [],
        addedAt: 0,
        lastPlayed: 0,
      };
      map.set(key, b);
    }
    b.tracks.push(t);
    b.duration += t.duration || 0;
    b.listens += t.stats.listens;
    b.plays += t.stats.plays;
    b.skips += t.stats.skips;
    b.ratingSum += t.stats.rating;
    b.addedAt = Math.max(b.addedAt, t.addedAt);
    b.lastPlayed = Math.max(b.lastPlayed, t.stats.lastPlayed || 0);
  }
  // A cover image used by songs of several different bands is a generic picture (e.g. one
  // image stamped on the whole library) and says nothing about a band — skip it for band art.
  const coverBands = new Map();
  for (const t of store.tracks) {
    if (!t.coverHash) continue;
    let set = coverBands.get(t.coverHash);
    if (!set) coverBands.set(t.coverHash, (set = new Set()));
    set.add(t.bandKey);
  }
  store.genericCovers = new Set([...coverBands].filter(([, bands]) => bands.size >= 3).map(([h]) => h));
  for (const b of map.values()) {
    b.count = b.tracks.length;
    b.rating = b.count ? b.ratingSum / b.count : 3;
    // Artwork: distinct, band-specific covers of the band's most listened songs.
    const seen = new Set();
    b.covers = b.tracks
      .filter((t) => t.hasCover && !store.genericCovers.has(t.coverHash))
      .sort((x, y) => y.stats.listens - x.stats.listens || y.stats.rating - x.stats.rating)
      .filter((t) => {
        if (!t.coverHash) return true;
        if (seen.has(t.coverHash)) return false;
        seen.add(t.coverHash);
        return true;
      })
      .slice(0, 4);
  }
  store.bandByKey = map;
  store.bands = [...map.values()].sort((a, b) => (a.unknown - b.unknown) || a.name.localeCompare(b.name));
}

/** Updates one song's stats after a play / rating change. */
export function patchStats(trackId, stats) {
  const t = store.byId.get(trackId);
  if (!t) return;
  t.stats = stats;
  computeBands();
  emit('stats', trackId);
}

export function setSettings(s) {
  store.settings = s;
  document.documentElement.dataset.accent = s.accent || 'violet';
  document.documentElement.dataset.shape = s.shape || 'rounded';
  emit('settings');
}

export function playlistById(id) {
  return store.playlists.find((p) => p.id === id);
}

/**
 * Band names that look like typos of each other ("KORPIIKLAANI" vs "KORPIKLAANI"),
 * as [smaller, bigger] pairs — offered as one-click merges.
 */
export function mergeSuggestions() {
  const bands = store.bands.filter((b) => !b.unknown);
  const dismissed = new Set(JSON.parse(localStorage.getItem('playr.dismissedMerges') || '[]'));
  const out = [];
  for (let i = 0; i < bands.length; i++) {
    for (let j = i + 1; j < bands.length; j++) {
      const a = bands[i];
      const b = bands[j];
      const ka = a.key;
      const kb = b.key;
      if (Math.abs(ka.length - kb.length) > 2 || Math.min(ka.length, kb.length) < 5) continue;
      if (ka[0] !== kb[0] && ka.slice(-2) !== kb.slice(-2)) continue;
      const d = levenshtein(ka, kb);
      const limit = Math.min(ka.length, kb.length) >= 9 ? 2 : 1;
      if (d === 0 || d > limit) continue;
      const [small, big] = a.count <= b.count ? [a, b] : [b, a];
      const id = `${small.key}>${big.key}`;
      if (!dismissed.has(id)) out.push({ id, from: small, into: big });
    }
  }
  return out.sort((x, y) => y.into.count - x.into.count);
}

export function dismissMerge(id) {
  const list = JSON.parse(localStorage.getItem('playr.dismissedMerges') || '[]');
  list.push(id);
  localStorage.setItem('playr.dismissedMerges', JSON.stringify(list));
}

export { bandKey };
