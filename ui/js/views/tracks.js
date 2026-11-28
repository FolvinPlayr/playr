// Song list pages: All songs, a band, a folder playlist.
import { store, playlistById, mergeSuggestions, dismissMerge } from '../store.js';
import { h, bandArt, btn, iconBtn } from '../dom.js';
import { icon } from '../icons.js';
import { TrackList } from '../components/tracklist.js';
import { stars } from '../components/stars.js';
import { openMenu, openMenuAt } from '../components/menu.js';
import { player } from '../player.js';
import { fmtLong, fmtNum, norm, plural, storageGet, storageSet } from '../util.js';
import { bandMenu, playlistMenu, shuffleBand, shufflePlaylist, choosePlaylistImage, findPlaylistImage, addFoldersToPlaylist, removePlaylistFolder } from '../actions.js';
import { api, thumbOf, playlistImage } from '../api.js';
import { mergeBands } from '../dialogs/merge.js';
import { registerView, go, back, canGoBack } from '../router.js';
import { toastError } from '../components/toast.js';
import { rowSplitter, getSize } from '../layout.js';

const byTitle = (a, b) => a.title.localeCompare(b.title, undefined, { sensitivity: 'base', numeric: true });
const byBand = (a, b) => (!a.bandKey - !b.bandKey) || a.band.localeCompare(b.band, undefined, { sensitivity: 'base' });

export const SORTS = {
  band: { label: 'Band A–Z', fn: (a, b) => byBand(a, b) || byTitle(a, b) },
  title: { label: 'Title A–Z', fn: (a, b) => byTitle(a, b) || byBand(a, b) },
  rating: { label: 'Highest rated', fn: (a, b) => b.stats.rating - a.stats.rating || b.stats.listens - a.stats.listens },
  listens: { label: 'Most played', fn: (a, b) => b.stats.listens - a.stats.listens || b.stats.listenTime - a.stats.listenTime },
  skips: { label: 'Most skipped', fn: (a, b) => b.stats.skips - a.stats.skips || a.stats.rating - b.stats.rating },
  added: { label: 'Recently added', fn: (a, b) => b.addedAt - a.addedAt || byBand(a, b) || byTitle(a, b) },
  played: { label: 'Recently played', fn: (a, b) => (b.stats.lastPlayed || 0) - (a.stats.lastPlayed || 0) },
  length: { label: 'Length', fn: (a, b) => a.duration - b.duration },
  file: { label: 'File name', fn: (a, b) => a.fileName.localeCompare(b.fileName, undefined, { numeric: true }) },
};

function searchText(t) {
  if (!t._s) t._s = norm(`${t.title} ${t.band} ${t.album || ''} ${t.fileName}`);
  return t._s;
}

function emptyState(iconName, title, text, action) {
  return h('div', { class: 'tl-empty' }, icon(iconName), h('h3', null, title), h('div', null, text), action || null);
}

function heroBackground(track) {
  const bg = h('div', { class: 'hero-bg gradient' });
  const src = thumbOf(track);
  if (src) {
    const img = new Image();
    img.src = src;
    img.alt = '';
    img.onerror = () => img.remove();
    bg.classList.remove('gradient');
    bg.append(img);
  }
  return bg;
}

function renderTrackPage(container, kind, param) {
  const view = h('div', { class: 'view' });
  container.append(view);
  const prefsKey = `playr.sort.${kind}`;
  let sort = storageGet(prefsKey, null) || { key: kind === 'band' ? 'title' : kind === 'playlist' ? 'band' : 'band', dir: 'asc' };
  let query = '';

  const hero = h('div', { class: 'hero' });
  const filterInput = h('input', { class: 'input', placeholder: 'Filter songs…', spellcheck: 'false', 'aria-label': 'Filter songs' });
  const sortSelect = h('select', { class: 'select', 'aria-label': 'Sort songs' }, Object.entries(SORTS).map(([k, s]) => h('option', { value: k }, s.label)));
  sortSelect.value = sort.key;
  const count = h('span', { class: 'count' });
  const toolbar = h('div', { class: 'toolbar' }, h('div', { class: 'filter' }, icon('search'), filterInput), sortSelect, count);

  const setSort = (key) => {
    sort = sort.key === key ? { key, dir: sort.dir === 'asc' ? 'desc' : 'asc' } : { key, dir: 'asc' };
    sortSelect.value = key;
    storageSet(prefsKey, sort);
    list.setSort(sort);
    refresh();
  };
  const list = new TrackList({ context: () => context(), sort, onSort: setSort });
  sortSelect.addEventListener('change', () => setSort(sortSelect.value));
  filterInput.addEventListener('input', () => {
    query = norm(filterInput.value.trim());
    refresh();
  });
  filterInput.addEventListener('keydown', (e) => {
    if (e.key === 'Escape' && filterInput.value) {
      filterInput.value = '';
      query = '';
      refresh();
      e.stopPropagation();
    } else if (e.key === 'ArrowDown') {
      e.preventDefault();
      list.el.focus();
      list.select(0);
    }
  });
  // Drag the line between the header and the list to shrink the header (all the way to hidden).
  const split = h('div', { class: 'list-split' },
    rowSplitter('--hero-h', 1, 0, () => window.innerHeight * 0.8, 270, 'Drag to resize the header · double-click to reset'));
  const syncHero = () => hero.classList.toggle('hero-gone', getSize('--hero-h', 270) < 24);
  window.addEventListener('resize', syncHero);
  syncHero();
  view.append(hero, toolbar, split, list.el);

  const band = () => store.bandByKey.get(param);
  const playlist = () => playlistById(param);
  function source() {
    if (kind === 'all') return store.tracks;
    if (kind === 'band') return band()?.tracks || [];
    return (playlist()?.trackIds || []).map((id) => store.byId.get(id)).filter(Boolean);
  }
  function context() {
    if (kind === 'all') return { type: 'all', label: 'All songs' };
    if (kind === 'band') return { type: 'band', key: param, label: band()?.name || 'Band' };
    return { type: 'playlist', key: param, label: playlist()?.name || 'Playlist' };
  }

  function actions(tracks, menuItems) {
    const ids = () => source().map((t) => t.id);
    const shuffle = btn('Shuffle', {
      cls: 'primary big',
      icon: 'shuffle',
      disabled: !tracks.length,
      onClick: () => {
        if (kind === 'band') shuffleBand(band());
        else if (kind === 'playlist') shufflePlaylist(playlist());
        else player.shuffleAll();
      },
    });
    const play = btn('Play', {
      cls: 'big',
      icon: 'play',
      disabled: !tracks.length,
      onClick: () => player.playIds(list.tracks.length ? list.tracks.map((t) => t.id) : ids(), { context: context() }),
    });
    const more = menuItems ? iconBtn('more', 'More', (e) => openMenuAt(e.currentTarget, menuItems())) : null;
    return h('div', { class: 'hero-actions' }, shuffle, play, more);
  }

  function statsLine(tracks) {
    const duration = tracks.reduce((s, t) => s + (t.duration || 0), 0);
    const listens = tracks.reduce((s, t) => s + t.stats.listens, 0);
    return [
      h('span', null, plural(tracks.length, 'song')),
      h('span', { class: 'dot' }, fmtLong(duration)),
      listens ? h('span', { class: 'dot' }, plural(listens, 'play')) : null,
    ];
  }

  function renderHero() {
    const tracks = source();
    hero.replaceChildren();
    if (kind === 'all') {
      const bands = store.bands.filter((b) => !b.unknown).length;
      hero.append(
        h('div', { class: 'hero-bg gradient' }),
        h('div', { class: 'hero-art gradient' }, icon('notes')),
        h('div', { class: 'hero-text' },
          h('div', { class: 'hero-kicker' }, 'Library'),
          h('h1', { class: 'hero-title' }, 'All songs'),
          h('div', { class: 'hero-sub' }, statsLine(tracks), h('span', { class: 'dot' }, plural(bands, 'band'))),
          actions(tracks)),
      );
      return;
    }
    if (kind === 'band') {
      const b = band();
      if (!b) {
        hero.append(h('div', { class: 'hero-bg gradient' }), h('div', { class: 'hero-text' },
          h('div', { class: 'hero-kicker' }, 'Band'), h('h1', { class: 'hero-title' }, 'Band not found'),
          h('div', { class: 'hero-sub' }, 'It may have been merged or its songs were removed.'),
          h('div', { class: 'hero-actions' }, btn('Go to Bands', { icon: 'bands', onClick: () => go('bands') }))));
        return;
      }
      const avg = tracks.length ? tracks.reduce((s, t) => s + t.stats.rating, 0) / tracks.length : 3;
      const suggestion = !b.unknown && mergeSuggestions().find((s) => s.from.key === b.key || s.into.key === b.key);
      hero.append(
        heroBackground(b.covers[0]),
        bandArt(b, 'hero-art'),
        h('div', { class: 'hero-text' },
          h('div', { class: 'hero-kicker' }, b.unknown ? 'No band in the file name' : 'Band'),
          h('h1', { class: 'hero-title' }, b.name),
          h('div', { class: 'hero-sub' }, statsLine(tracks),
            h('span', { class: 'dot', title: 'Average rating of their songs' }, stars({ rating: avg }), h('span', { class: 'rating-num' }, `avg ${avg.toFixed(1)}`))),
          b.unknown
            ? h('div', { class: 'field-hint', style: { maxWidth: '640px', marginTop: '6px' } },
                'These file names don\'t start with a band in capitals. Rename them like “BAND NAME song name” or set their Artist tag, and they move to their band.')
            : null,
          suggestion ? mergeNotice(suggestion) : null,
          actions(tracks, b.unknown ? null : () => bandMenu(b))),
      );
      return;
    }
    const pl = playlist();
    if (!pl) {
      hero.append(h('div', { class: 'hero-text' }, h('h1', { class: 'hero-title' }, 'Playlist not found'),
        h('div', { class: 'hero-actions' }, btn('All songs', { icon: 'music', onClick: () => go('songs') }))));
      return;
    }
    const covers = tracks.filter((t) => t.hasCover && !store.genericCovers.has(t.coverHash)).slice(0, 4);
    const custom = playlistImage(pl);
    const art = custom
      ? h('div', { class: 'hero-art custom' }, h('img', { src: custom, alt: '' }))
      : bandArt({ key: pl.name, name: pl.name, covers }, 'hero-art');
    art.title = 'Right-click to change the playlist picture';
    art.addEventListener('contextmenu', (e) => {
      e.preventDefault();
      openMenu([
        { label: 'Choose picture…', icon: 'image', onClick: () => choosePlaylistImage(pl) },
        { label: 'Find a picture online…', icon: 'search', onClick: () => findPlaylistImage(pl) },
        pl.image && { label: 'Use song covers again', icon: 'refresh', onClick: () => api.setPlaylistImage(pl.id, null).catch(toastError) },
      ].filter(Boolean), e.clientX, e.clientY, 'Playlist picture');
    });
    const chips = h('div', { class: 'folder-chips' },
      pl.folders.map((f) => {
        const name = f.path.split(/[\\/]/).pop() || f.path;
        const folderIcon = icon('folder');
        folderIcon.style.cssText = 'width:13px;height:13px;color:#fbbf24';
        return h('span', {
          class: `folder-chip ${f.exists ? '' : 'missing'}`,
          title: `${f.path}\n${f.songs} songs${f.recursive ? ' (with sub-folders)' : ''}${f.exists ? '' : '\nThis folder can’t be found'}`,
        },
        folderIcon,
        h('span', { onClick: () => api.openFolder(f.path).catch(toastError) }, name),
        pl.folders.length > 1 ? iconBtn('x', 'Remove this folder from the playlist', () => removePlaylistFolder(pl, f.path), 'small') : null);
      }),
      h('span', { class: 'folder-chip add', title: 'Add more folders to this playlist', onClick: () => addFoldersToPlaylist(pl) }, '+ Add folder'));
    hero.append(
      heroBackground(covers[0]),
      art,
      h('div', { class: 'hero-text' },
        h('div', { class: 'hero-kicker' }, pl.folders.length > 1 ? `Playlist · ${pl.folders.length} folders` : 'Folder playlist',
          h('span', { class: 'pill good live', title: 'Updates by itself when files are added or deleted' }, 'LIVE')),
        h('h1', { class: 'hero-title' }, pl.name),
        h('div', { class: 'hero-sub' }, statsLine(tracks)),
        chips,
        !pl.exists ? h('div', { class: 'notice warn', style: { marginTop: '10px', maxWidth: '40rem' } }, icon('alert'), h('div', null, 'A folder of this playlist can\'t be found. Was it moved or renamed?')) : null,
        actions(tracks, () => playlistMenu(pl))),
    );
  }

  function mergeNotice(s) {
    const n = h('div', { class: 'notice', style: { marginTop: '12px', maxWidth: '640px', alignItems: 'center' } }, icon('merge'),
      h('div', { class: 'grow' }, `“${s.from.name}” (${plural(s.from.count, 'song')}) looks like a typo of “${s.into.name}”.`),
      btn('Merge', { cls: 'small primary', onClick: async () => { if (await mergeBands(s.from, s.into) && param === s.from.key) go('band', s.into.key, { replace: true }); } }),
      btn('Not the same', { cls: 'small ghost', onClick: () => { dismissMerge(s.id); n.remove(); } }));
    return n;
  }

  function refresh() {
    const all = source();
    let tracks = query ? all.filter((t) => searchText(t).includes(query)) : all.slice();
    const fn = SORTS[sort.key]?.fn || SORTS.band.fn;
    tracks.sort(sort.dir === 'desc' ? (a, b) => fn(b, a) : fn);
    if (!all.length) {
      if (kind === 'playlist' && playlist()) {
        list.setEmpty(emptyState('folder', 'This folder has no songs yet', 'Put music files into the folder and they show up here automatically.',
          btn('Open folder', { icon: 'folderOpen', onClick: () => api.openFolder(playlist().path).catch(toastError) })));
      } else if (store.scanning) {
        list.setEmpty(h('div', { class: 'tl-empty' }, h('div', { class: 'spinner big' }), h('h3', null, 'Scanning your music…'), h('div', null, 'Songs appear here as soon as the scan finishes.')));
      } else {
        list.setEmpty(emptyState('music', 'No songs here', canGoBack() ? 'Nothing to show.' : 'Add a music folder in Settings.',
          canGoBack() ? btn('Back', { icon: 'back', onClick: back }) : btn('Open settings', { icon: 'settings', onClick: () => go('settings') })));
      }
    } else {
      list.setEmpty(emptyState('search', `No songs match “${filterInput.value}”`, 'Try another word — title, band, album and file name are searched.'));
    }
    list.setTracks(tracks);
    count.textContent = query ? `${fmtNum(tracks.length)} of ${plural(all.length, 'song')}` : plural(all.length, 'song');
  }

  renderHero();
  refresh();
  if (kind !== 'all') requestAnimationFrame(() => list.el.focus({ preventScroll: true }));

  return {
    update() {
      renderHero();
      refresh();
    },
    destroy() {
      list.destroy();
      window.removeEventListener('resize', syncHero);
    },
    list,
    focusFilter() {
      filterInput.focus();
      filterInput.select();
    },
  };
}

registerView('songs', (c) => renderTrackPage(c, 'all', null));
registerView('band', (c, key) => renderTrackPage(c, 'band', key));
registerView('playlist', (c, id) => renderTrackPage(c, 'playlist', id));
