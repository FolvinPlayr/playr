// App start-up: load data, build the UI, wire events and keyboard shortcuts.
import { api, listen } from './api.js';
import { store, setLibrary, setSettings, emit, on, reloadLibrary } from './store.js';
import { icon } from './icons.js';
import { debounce, isTyping, plural, storageGet, storageSet } from './util.js';
import { go, back, canGoBack, refreshView, route } from './router.js';
import { player } from './player.js';
import { initSidebar } from './sidebar.js';
import { initPlayerBar } from './playerbar.js';
import { initQueue } from './queue.js';
import { initSearch } from './search.js';
import { initJobs } from './jobs.js';
import { initVisualizer } from './visualizer.js';
import { initEq } from './components/eq.js';
import { toast } from './components/toast.js';
import { comboOf, actionFor, capture } from './keys.js';
import { initLayout, applyZoom, currentZoom } from './layout.js';
import { openTrackInfo } from './actions.js';
import './views/tracks.js';
import './views/bands.js';
import './views/stats.js';
import './views/settings.js';
import './views/welcome.js';

let search;

function currentList() {
  return document.querySelector('#main .tl');
}

function listApi() {
  return currentList()?.__list || null;
}

function focusFilter() {
  const f = document.querySelector('#main .filter input');
  if (f) {
    f.focus();
    f.select();
  }
}

function zoomBy(delta) {
  const z = applyZoom(delta === 0 ? 1 : currentZoom() + delta);
  api.updateSettings({ uiZoom: z }).then(setSettings).catch(() => {});
  toast(`Interface size ${Math.round(z * 100)}%`);
}

const RUN = {
  playPause: () => player.toggle(),
  next: () => player.next(),
  prev: () => player.prev(),
  seekFwd: () => player.seek(player.audio.currentTime + 10),
  seekBack: () => player.seek(player.audio.currentTime - 10),
  volUp: () => player.setVolume(player.state.volume + 0.05),
  volDown: () => player.setVolume(player.state.volume - 0.05),
  mute: () => player.toggleMute(),
  shuffle: () => {
    player.toggleShuffle();
    toast(player.state.shuffle ? 'Shuffle on' : 'Shuffle off');
  },
  repeat: () => {
    player.cycleRepeat();
    const r = player.state.repeat;
    toast(r === 'off' ? 'Repeat off' : r === 'all' ? 'Repeating the queue' : 'Repeating this song');
  },
  search: () => search.focus(),
  filter: focusFilter,
  queue: () => emit('toggle-queue'),
  visualizer: () => emit('toggle-viz'),
  back: () => back(),
  goSongs: () => go('songs'),
  goBands: () => go('bands'),
  goStats: () => go('stats'),
  playSelected: () => listApi()?.playCursor(),
  editTags: () => listApi()?.editSelected(),
  deleteSongs: () => listApi()?.deleteSelected(),
  selectAll: () => listApi()?.selectAll(),
  songInfo: () => {
    const sel = listApi()?.selectedTracks() || [];
    const t = sel.length === 1 ? sel[0] : player.info()?.track;
    if (t) openTrackInfo(t.id);
  },
  zoomIn: () => zoomBy(0.1),
  zoomOut: () => zoomBy(-0.1),
  zoomReset: () => zoomBy(0),
};

// Shortcuts that still work while typing in a text box.
const WHILE_TYPING = new Set(['search', 'filter', 'queue', 'goSongs', 'goBands', 'goStats', 'zoomIn', 'zoomOut', 'zoomReset', 'next', 'prev']);

function initShortcuts() {
  document.addEventListener('keydown', (e) => {
    if (capture.active || document.querySelector('.modal-backdrop')) return;
    const combo = comboOf(e);
    if (!combo) return;
    const id = actionFor(combo);
    if (!id || !RUN[id]) return;
    const typing = isTyping(e);
    if (typing && (!WHILE_TYPING.has(id) || !/^(Ctrl|Alt)\+/.test(combo))) return;
    e.preventDefault();
    e.stopPropagation();
    RUN[id]();
  });
  // Mouse "back" button.
  window.addEventListener('mouseup', (e) => {
    if (e.button === 3) back();
  });
}

function initTopbar() {
  document.querySelector('.brand-logo').append(icon('logo'));
  const backBtn = document.getElementById('backBtn');
  backBtn.append(icon('back'));
  backBtn.addEventListener('click', back);
  on('route', (r) => {
    backBtn.disabled = !canGoBack();
    if (r.name !== 'welcome') storageSet('playr.lastRoute', r);
  });
  // Block the webview's default context menu outside text fields.
  document.addEventListener('contextmenu', (e) => {
    if (!isTyping(e)) e.preventDefault();
  });
}

async function boot() {
  const b = await api.bootstrap();
  store.platform = b.platform;
  store.hasYtdlp = b.hasYtdlp;
  store.hasFfmpeg = b.hasFfmpeg;
  store.version = b.version;
  store.dataDir = b.dataDir;
  setSettings(b.settings);
  setLibrary(await api.library());

  initLayout();
  applyZoom(store.settings.uiZoom || 1);
  initTopbar();
  initSidebar();
  initPlayerBar();
  initQueue();
  search = initSearch();
  initJobs();
  initVisualizer();
  initEq();
  initShortcuts();

  const reload = debounce(async () => {
    await reloadLibrary();
  }, 200);
  await listen('library-updated', reload);
  await listen('scan-state', (v) => {
    store.scanning = v;
    emit('scan');
  });
  await listen('scan-progress', (p) => emit('scan-progress', p));
  await listen('scan-report', (r) => {
    if (r.added && store.loaded && store.tracks.length > r.added) toast(`${plural(r.added, 'new song')} added to your library`, { type: 'success' });
  });
  await listen('toast', (t) => toast(t.message, { type: t.kind || 'info' }));
  on('library', () => refreshView());
  on('reveal-playing', () => {
    const it = player.current();
    if (!it || it.kind !== 'local') return;
    const t = store.byId.get(it.id);
    const r = route();
    if (!(r?.name === 'band' && r.param === t.bandKey) && !(r?.name === 'songs')) go('band', t.bandKey || '');
    setTimeout(() => {
      const list = document.querySelector('#main .tl');
      list?.__list?.revealPlaying();
    }, 60);
  });

  player.restore();
  // Handy for troubleshooting from DevTools.
  window.__playr = { player, store };

  if (!store.settings.libraryFolders.length && !store.playlists.length && !store.tracks.length) {
    go('welcome');
  } else {
    const last = storageGet('playr.lastRoute', null);
    if (last && ['songs', 'bands', 'stats', 'settings', 'band', 'playlist'].includes(last.name)) go(last.name, last.param);
    else go('bands');
  }

  if (!store.hasYtdlp) console.info('yt-dlp not found: YouTube Music playback disabled until installed');
}

boot().catch((e) => {
  console.error(e);
  document.getElementById('main').textContent = `Playr couldn't start: ${e}`;
});
