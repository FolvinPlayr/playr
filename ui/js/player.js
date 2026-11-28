// Playback, the play queue, and listening-session tracking for stats.
//
// A song counts as "listened" when at least 80% of it was actually heard. We track which
// seconds of the song were played (seeking ahead doesn't count, replaying doesn't count twice)
// and report every session to the backend, which turns them into stats and ratings.

import { api, trackSrc, ytSrc, coverOf, setWindowTitle } from './api.js';
import { store, on, emit, patchStats, playlistById } from './store.js';
import { bandKey, clamp, shuffleArray, storageGet, storageSet } from './util.js';
import { toast } from './components/toast.js';

const audio = new Audio();
audio.preload = 'auto';
// Needed so the audio can be routed through Web Audio (volume above 100%).
audio.crossOrigin = 'anonymous';

/** Volume is an exact gain: 1 = 100 %, up to 3 = 300 %. Above 100 % needs Web Audio. */
export const MAX_VOLUME = 3;
let actx = null;
let gainNode = null;
let sourceNode = null;
let analyserNode = null;

function ensureGraph() {
  if (actx) {
    if (actx.state === 'suspended') actx.resume().catch(() => {});
    return;
  }
  try {
    actx = new (window.AudioContext || window.webkitAudioContext)();
    const src = actx.createMediaElementSource(audio);
    sourceNode = src;
    gainNode = actx.createGain();
    src.connect(gainNode).connect(actx.destination);
    if (actx.state === 'suspended') actx.resume().catch(() => {});
  } catch (e) {
    console.warn('Volume boost unavailable:', e);
    gainNode = null;
  }
  applyVolume();
}

let qidSeq = 0;
let loadToken = 0;
/** Load request the user paused before it started playing. */
let pausedLoad = 0;
let pendingResume = 0;
let session = null;

const state = {
  queue: [],
  index: -1,
  shuffle: storageGet('playr.shuffle', false),
  repeat: storageGet('playr.repeat', 'off'), // off | all | one
  context: null, // { type, key, label }
  status: 'idle', // idle | loading | playing | paused
  buffering: false,
  volume: clamp(Number(storageGet('playr.volume', 0.8)) || 0, 0, MAX_VOLUME),
  muted: false,
  original: null,
};

// ---------------------------------------------------------------------------------------------
// Queue items

export const localItem = (id) => ({ qid: ++qidSeq, kind: 'local', id });
export const onlineItem = (r) => ({
  qid: ++qidSeq,
  kind: 'online',
  videoId: r.videoId,
  title: r.title,
  artist: r.artist || '',
  album: r.album || null,
  duration: r.duration || null,
  thumbnail: r.thumbnail || null,
  thumbnailLarge: r.thumbnailLarge || r.thumbnail || null,
});

/** Display info for a queue item (local song or online result). */
export function itemInfo(item) {
  if (!item) return null;
  if (item.kind === 'local') {
    const t = store.byId.get(item.id);
    if (!t) return { title: 'Missing song', band: '', bandKey: '', missing: true, online: false };
    return { title: t.title, band: t.band, bandKey: t.bandKey, album: t.album, duration: t.duration, track: t, cover: coverOf(t), online: false };
  }
  return {
    title: item.title,
    band: item.artist,
    bandKey: bandKey(item.artist),
    album: item.album,
    duration: item.duration,
    cover: item.thumbnailLarge || item.thumbnail,
    thumb: item.thumbnail,
    online: true,
    item,
  };
}

const current = () => state.queue[state.index] || null;

function changed(what) {
  emit('player', what);
}

// ---------------------------------------------------------------------------------------------
// Listening sessions

function startSession(item, manual) {
  session = {
    item,
    manual,
    context: state.context ? `${state.context.type}:${state.context.key ?? ''}` : null,
    startedAt: Math.floor(Date.now() / 1000),
    covered: null,
    lastPos: audio.currentTime || 0,
  };
  ensureCoverage();
}

function ensureCoverage() {
  if (session && !session.covered && Number.isFinite(audio.duration) && audio.duration > 0) {
    session.covered = new Uint8Array(Math.max(1, Math.ceil(audio.duration)));
  }
}

function heard(s) {
  if (!s?.covered) return { listened: 0, total: 0, fraction: 0 };
  let n = 0;
  for (const v of s.covered) n += v;
  return { listened: n, total: s.covered.length, fraction: n / s.covered.length };
}

function sessionPayload(s, outcome) {
  const { listened, total, fraction } = heard(s);
  const it = s.item;
  return {
    trackId: it.kind === 'local' ? it.id : null,
    online:
      it.kind === 'online'
        ? { videoId: it.videoId, title: it.title, artist: it.artist, album: it.album, thumbnail: it.thumbnailLarge || it.thumbnail, duration: it.duration || total }
        : null,
    startedAt: s.startedAt,
    listened,
    duration: total,
    fraction,
    outcome,
    manual: !!s.manual,
    context: s.context,
  };
}

/** Ends the current listening session: 'complete' (reached the end), 'skip' or 'stop'. */
function finishSession(outcome) {
  const s = session;
  session = null;
  if (!s || !s.covered) return;
  const payload = sessionPayload(s, outcome);
  api
    .recordPlay(payload)
    .then((res) => {
      if (res) patchStats(res.trackId, res.stats);
      if (res && payload.online) emit('online-played', res.trackId);
    })
    .catch((e) => console.warn('record_play failed', e));
}

audio.addEventListener('timeupdate', () => {
  if (!session) return;
  ensureCoverage();
  const pos = audio.currentTime;
  const delta = pos - session.lastPos;
  // Normal playback advances a little at a time; big jumps are seeks and don't count.
  if (session.covered && delta > 0 && delta < 10 && !audio.seeking) {
    const end = Math.min(Math.floor(pos), session.covered.length);
    for (let i = Math.floor(session.lastPos); i < end; i++) session.covered[i] = 1;
  }
  session.lastPos = pos;
  changed('time');
});

audio.addEventListener('seeked', () => {
  if (session) session.lastPos = audio.currentTime;
});

audio.addEventListener('ended', () => {
  if (session?.covered && audio.duration - session.lastPos < 3) {
    for (let i = Math.floor(session.lastPos); i < session.covered.length; i++) session.covered[i] = 1;
  }
  next(true);
});

audio.addEventListener('loadedmetadata', () => {
  if (pendingResume) {
    audio.currentTime = Math.min(pendingResume, Math.max(0, audio.duration - 1));
    pendingResume = 0;
    if (session) session.lastPos = audio.currentTime;
  }
  ensureCoverage();
  const it = current();
  if (it?.kind === 'online' && Number.isFinite(audio.duration)) it.duration = audio.duration;
  changed('time');
});

audio.addEventListener('playing', () => {
  state.status = 'playing';
  state.buffering = false;
  changed('state');
});
audio.addEventListener('pause', () => {
  if (state.status === 'loading') return;
  state.status = 'paused';
  changed('state');
  persist();
});
audio.addEventListener('waiting', () => {
  state.buffering = true;
  changed('state');
});
audio.addEventListener('canplay', () => {
  state.buffering = false;
  changed('state');
});
audio.addEventListener('progress', () => changed('time'));
audio.addEventListener('error', () => {
  if (!audio.getAttribute('src') || state.status === 'idle') return;
  const code = audio.error?.code;
  const it = current();
  const why = code === 4 ? "this file's format isn't supported here" : 'the audio could not be loaded';
  failed(`Can't play “${itemInfo(it)?.title || 'this song'}” — ${why}.`);
});

// Report progress regularly so an unexpected close doesn't lose the listen.
setInterval(() => {
  if (session && state.status === 'playing' && session.covered) {
    api.heartbeat(sessionPayload(session, 'stop')).catch(() => {});
  }
}, 10000);
setInterval(() => {
  if (state.status === 'playing') persist();
}, 5000);

// ---------------------------------------------------------------------------------------------
// Loading & transport

function failed(message) {
  state.status = 'paused';
  state.buffering = false;
  session = null;
  changed('state');
  toast(message, { type: 'error' });
  if (state.index < state.queue.length - 1) {
    const token = loadToken;
    setTimeout(() => {
      if (token === loadToken) load(state.index + 1, { manual: false });
    }, 1800);
  }
}

async function load(index, { manual = false, autoplay = true, resumeAt = 0 } = {}) {
  const token = ++loadToken;
  state.index = index;
  const item = current();
  if (!item) return;
  state.status = 'loading';
  state.buffering = false;
  session = null;
  changed('track');
  let src;
  if (item.kind === 'online') {
    audio.pause();
    try {
      const prep = await api.ytPrepare(item.videoId);
      if (token !== loadToken) return;
      if (prep.duration) item.duration = prep.duration;
      if (!item.artist && prep.artist) item.artist = prep.artist;
      src = ytSrc(item.videoId);
    } catch (e) {
      if (token !== loadToken) return;
      failed(`Couldn't load from YouTube Music: ${e}`);
      return;
    }
  } else {
    if (!store.byId.has(item.id)) {
      failed('That song is no longer in your library.');
      return;
    }
    src = trackSrc(item.id);
  }
  pendingResume = resumeAt;
  audio.src = src;
  ensureGraph();
  startSession(item, manual);
  updateMediaSession();
  updateTitle();
  persist();
  if (!autoplay || pausedLoad === token) {
    state.status = 'paused';
    changed('state');
    return;
  }
  try {
    await audio.play();
  } catch (e) {
    if (token !== loadToken) return;
    if (e.name === 'AbortError') {
      // Paused while it was starting.
      if (audio.paused) {
        state.status = 'paused';
        changed('state');
      }
      return;
    }
    failed(`Can't play this song: ${e.message || e}`);
  }
}

function weight(item) {
  if (item.kind !== 'local') return 1;
  const t = store.byId.get(item.id);
  return Math.pow((t ? t.stats.rating : 3) / 3, 2);
}

/** Random order; "smart" shuffle lets well-liked songs come up sooner and more often. */
function shuffled(items) {
  if (!store.settings.smartShuffle) return shuffleArray(items);
  return items
    .map((it) => ({ it, k: Math.pow(Math.random(), 1 / Math.max(0.05, weight(it))) }))
    .sort((a, b) => b.k - a.k)
    .map((x) => x.it);
}

function liveIds(ctx) {
  if (!ctx) return null;
  if (ctx.type === 'band') return store.bandByKey.get(ctx.key)?.tracks.map((t) => t.id) ?? null;
  if (ctx.type === 'playlist') return playlistById(ctx.key)?.trackIds ?? null;
  if (ctx.type === 'all') return store.tracks.map((t) => t.id);
  if (ctx.type === 'mix') return (ctx.keys || []).flatMap((k) => store.bandByKey.get(k)?.tracks.map((t) => t.id) ?? []);
  return null;
}

/**
 * Starts playing a list of queue items.
 * opts: { start: index of the song to start with (null = first / random), shuffle, context, manual }
 */
function playItems(items, { start = null, shuffle = false, context = null, manual = true } = {}) {
  if (!items.length) return;
  finishSession('skip');
  state.context = context;
  if (context) context.known = new Set(items.filter((i) => i.kind === 'local').map((i) => i.id));
  if (shuffle) {
    state.original = items.slice();
    if (start != null && items[start]) {
      const first = items[start];
      state.queue = [first, ...shuffled(items.filter((_, i) => i !== start))];
    } else {
      state.queue = shuffled(items);
    }
    state.index = 0;
  } else {
    state.original = null;
    state.queue = items.slice();
    state.index = start ?? 0;
  }
  state.shuffle = shuffle;
  storageSet('playr.shuffle', shuffle);
  changed('queue');
  load(state.index, { manual: manual && start != null });
}

function next(auto = false) {
  if (!state.queue.length) return;
  if (auto && state.repeat === 'one') {
    finishSession('complete');
    load(state.index, { manual: false });
    return;
  }
  let i = state.index + 1;
  if (i >= state.queue.length) {
    if (state.repeat !== 'all') {
      if (auto) {
        finishSession('complete');
        state.status = 'paused';
        audio.currentTime = 0;
        changed('state');
      } else {
        toast('That was the last song in the queue.');
      }
      return;
    }
    if (state.shuffle) {
      const cur = current();
      const rest = shuffled(state.queue.filter((x) => x !== cur));
      state.queue = [...rest, cur].filter(Boolean);
      changed('queue');
    }
    i = 0;
  }
  finishSession(auto ? 'complete' : 'skip');
  load(i, { manual: false });
}

function prev() {
  if (audio.currentTime > 3 || state.index <= 0) {
    audio.currentTime = 0;
    if (session) session.lastPos = 0;
    return;
  }
  finishSession('skip');
  load(state.index - 1, { manual: true });
}

function play() {
  const it = current();
  if (!it) {
    if (store.tracks.length) shuffleAll();
    return;
  }
  if (!audio.getAttribute('src')) {
    load(state.index, { manual: true, resumeAt: pendingResume });
    return;
  }
  if (!session) startSession(it, false);
  ensureGraph();
  audio.play().catch((e) => {
    if (e.name !== 'AbortError') toast(`Can't play: ${e.message || e}`, { type: 'error' });
  });
}

function pause() {
  audio.pause();
  if (state.status === 'loading') {
    // Don't start playing once loading finishes.
    pausedLoad = loadToken;
    state.status = 'paused';
    state.buffering = false;
    changed('state');
  }
}

function toggle() {
  if (state.status === 'playing' || state.status === 'loading') pause();
  else play();
}

function seek(seconds) {
  if (!Number.isFinite(audio.duration)) return;
  audio.currentTime = clamp(seconds, 0, audio.duration);
  if (session) session.lastPos = audio.currentTime;
  changed('time');
}

function setVolume(v) {
  state.volume = clamp(Math.round(v * 100) / 100, 0, MAX_VOLUME);
  state.muted = false;
  applyVolume();
  storageSet('playr.volume', state.volume);
  changed('volume');
}

function applyVolume() {
  const v = state.muted ? 0 : state.volume;
  if (gainNode) {
    audio.volume = 1;
    gainNode.gain.value = v;
  } else {
    audio.volume = Math.min(1, v);
  }
}

function toggleMute() {
  state.muted = !state.muted;
  applyVolume();
  changed('volume');
}

function toggleShuffle() {
  const cur = current();
  if (!state.shuffle) {
    state.original = state.queue.slice();
    const head = state.queue.slice(0, state.index + 1);
    state.queue = [...head, ...shuffled(state.queue.slice(state.index + 1))];
    state.shuffle = true;
  } else {
    if (state.original) {
      const ids = new Set(state.queue.map((q) => q.qid));
      const extra = state.queue.filter((q) => !state.original.some((o) => o.qid === q.qid));
      state.queue = [...state.original.filter((o) => ids.has(o.qid)), ...extra];
      state.index = Math.max(0, state.queue.findIndex((q) => q === cur));
    }
    state.original = null;
    state.shuffle = false;
  }
  storageSet('playr.shuffle', state.shuffle);
  changed('queue');
  persist();
}

function cycleRepeat() {
  state.repeat = state.repeat === 'off' ? 'all' : state.repeat === 'all' ? 'one' : 'off';
  storageSet('playr.repeat', state.repeat);
  changed('state');
}

function jump(i) {
  if (i < 0 || i >= state.queue.length) return;
  finishSession('skip');
  load(i, { manual: true });
}

function removeAt(i) {
  if (i < 0 || i >= state.queue.length) return;
  if (i === state.index) {
    finishSession('skip');
    state.queue.splice(i, 1);
    if (state.queue.length) load(Math.min(i, state.queue.length - 1), { manual: false });
    else stop();
  } else {
    state.queue.splice(i, 1);
    if (i < state.index) state.index--;
  }
  changed('queue');
  persist();
}

function move(from, to) {
  if (from === to || from < 0 || from >= state.queue.length) return;
  const cur = current();
  const [item] = state.queue.splice(from, 1);
  state.queue.splice(clamp(to, 0, state.queue.length), 0, item);
  state.index = state.queue.indexOf(cur);
  changed('queue');
  persist();
}

function clearUpcoming() {
  state.queue = state.queue.slice(0, state.index + 1);
  changed('queue');
  persist();
}

function stop() {
  finishSession('stop');
  audio.pause();
  audio.removeAttribute('src');
  audio.load();
  state.queue = [];
  state.index = -1;
  state.status = 'idle';
  state.context = null;
  changed('track');
  changed('queue');
  updateTitle();
  persist();
}

function playNext(items) {
  if (!items.length) return;
  if (!current()) return playItems(items, {});
  state.queue.splice(state.index + 1, 0, ...items);
  changed('queue');
  persist();
}

function enqueue(items) {
  if (!items.length) return;
  if (!current()) return playItems(items, {});
  state.queue.push(...items);
  changed('queue');
  persist();
}

/** Plays one item right now, keeping the rest of the queue after it. */
function playNow(item) {
  if (!current()) return playItems([item], { start: 0 });
  finishSession('skip');
  state.queue.splice(state.index + 1, 0, item);
  changed('queue');
  load(state.index + 1, { manual: true });
}

function shuffleAll() {
  playItems(store.tracks.map((t) => localItem(t.id)), { shuffle: true, context: { type: 'all', label: 'All songs' } });
}

// ---------------------------------------------------------------------------------------------
// Keeping the queue in sync with the library (live folder playlists)

on('library', () => {
  if (!state.queue.length) return;
  const cur = current();
  const before = state.queue.length;
  state.queue = state.queue.filter((q) => q === cur || q.kind !== 'local' || store.byId.has(q.id));
  state.index = state.queue.indexOf(cur);
  // New files that appeared in the band / folder being played join the queue.
  const ctx = state.context;
  const ids = liveIds(ctx);
  let added = 0;
  if (ids && ctx.known) {
    const fresh = ids.filter((id) => !ctx.known.has(id));
    for (const id of fresh) {
      ctx.known.add(id);
      const item = localItem(id);
      if (state.shuffle) {
        const pos = state.index + 1 + Math.floor(Math.random() * (state.queue.length - state.index));
        state.queue.splice(pos, 0, item);
      } else {
        state.queue.push(item);
      }
      added++;
    }
  }
  if (added || state.queue.length !== before) changed('queue');
  changed('track');
});

// ---------------------------------------------------------------------------------------------
// OS integration & persistence

function updateMediaSession() {
  if (!('mediaSession' in navigator)) return;
  const info = itemInfo(current());
  if (!info) return;
  try {
    navigator.mediaSession.metadata = new MediaMetadata({
      title: info.title,
      artist: info.band || '',
      album: info.album || '',
      artwork: info.cover ? [{ src: info.cover, sizes: '512x512' }] : [],
    });
  } catch { /* unsupported */ }
}

if ('mediaSession' in navigator) {
  const set = (action, fn) => {
    try {
      navigator.mediaSession.setActionHandler(action, fn);
    } catch { /* unsupported action */ }
  };
  set('play', () => play());
  set('pause', () => pause());
  set('previoustrack', () => prev());
  set('nexttrack', () => next(false));
  set('seekto', (d) => seek(d.seekTime));
}

function updateTitle() {
  const info = itemInfo(current());
  setWindowTitle(info && !info.missing ? `${info.title}${info.band ? ' — ' + info.band : ''} · Playr` : 'Playr');
}

function persist() {
  const items = state.queue.map(({ qid, ...rest }) => rest);
  storageSet('playr.queue', {
    items: items.length > 3000 ? items.slice(0, 3000) : items,
    index: state.index,
    position: audio.currentTime || 0,
    context: state.context ? { type: state.context.type, key: state.context.key, keys: state.context.keys, label: state.context.label } : null,
  });
}

/** Restores the last queue (paused) when the app starts. */
function restore() {
  const saved = storageGet('playr.queue', null);
  if (!saved?.items?.length) return;
  const items = saved.items
    .map((x) => ({ ...x, qid: ++qidSeq }))
    .filter((x) => x.kind === 'online' || store.byId.has(x.id));
  if (!items.length) return;
  const cur = saved.items[saved.index];
  let index = items.findIndex((x) => cur && x.kind === cur.kind && (x.id === cur.id || (x.videoId && x.videoId === cur.videoId)));
  if (index < 0) index = 0;
  state.queue = items;
  state.index = index;
  state.context = saved.context || null;
  if (state.context) {
    state.context.known = new Set([...(liveIds(state.context) || []), ...items.filter((i) => i.kind === 'local').map((i) => i.id)]);
  }
  state.status = 'paused';
  pendingResume = saved.position || 0;
  const it = current();
  if (it.kind === 'local') {
    audio.src = trackSrc(it.id);
  }
  updateMediaSession();
  updateTitle();
  changed('queue');
  changed('track');
}

window.addEventListener('beforeunload', () => {
  persist();
  if (session?.covered) api.heartbeat(sessionPayload(session, 'stop')).catch(() => {});
});

applyVolume();

export const player = {
  audio,
  /** For troubleshooting: the Web Audio nodes used for volume. */
  graph: () => ({ ctx: actx, gain: gainNode }),
  /** Audio analyser for the visualizer (taps the sound before the volume, so it looks the same at any volume). */
  analyser() {
    if (!sourceNode) return null;
    if (!analyserNode) {
      analyserNode = actx.createAnalyser();
      analyserNode.fftSize = 4096;
      analyserNode.smoothingTimeConstant = 0.78;
      sourceNode.connect(analyserNode);
    }
    return analyserNode;
  },
  state,
  current,
  info: () => itemInfo(current()),
  isPlayingTrack: (id) => current()?.kind === 'local' && current().id === id,
  playItems,
  playIds: (ids, opts) => playItems(ids.map(localItem), opts),
  shuffleIds: (ids, context) => playItems(ids.map(localItem), { shuffle: true, context }),
  shuffleAll,
  playNow,
  playNext,
  enqueue,
  next: () => next(false),
  prev,
  play,
  pause,
  toggle,
  seek,
  setVolume,
  toggleMute,
  toggleShuffle,
  cycleRepeat,
  jump,
  removeAt,
  move,
  clearUpcoming,
  stop,
  restore,
};
