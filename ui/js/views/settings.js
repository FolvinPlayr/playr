// Settings.
import { api } from '../api.js';
import { store, setSettings, on } from '../store.js';
import { h, btn, toggle, iconBtn } from '../dom.js';
import { icon } from '../icons.js';
import { plural } from '../util.js';
import { registerView, go } from '../router.js';
import { toast, toastError } from '../components/toast.js';
import { confirmDialog } from '../components/modal.js';
import { addLibraryFolderFlow, addPlaylistFlow, addSubfolderPlaylistsFlow, removePlaylist, trashName, addFoldersToPlaylist, removePlaylistFolder } from '../actions.js';
import { ACTIONS, bindingsFor, isCustom, prettyCombo, comboOf, withBinding, withoutCustom, labelOf, capture } from '../keys.js';
import { applyZoom } from '../layout.js';

const ACCENTS = [
  ['violet', 'linear-gradient(135deg,#8b5cf6,#ec4899)'],
  ['ember', 'linear-gradient(135deg,#f97316,#ef4444)'],
  ['ocean', 'linear-gradient(135deg,#0ea5e9,#6366f1)'],
  ['forest', 'linear-gradient(135deg,#10b981,#14b8a6)'],
  ['gold', 'linear-gradient(135deg,#eab308,#f97316)'],
  ['rose', 'linear-gradient(135deg,#f43f5e,#a855f7)'],
];

async function save(patch, message) {
  try {
    setSettings(await api.updateSettings(patch));
    if (message) toast(message, { type: 'success' });
  } catch (e) {
    toastError(e);
  }
}

function setting(title, desc, control) {
  return h('div', { class: 'setting' }, h('div', { class: 's-text' }, h('div', { class: 's-title' }, title), desc ? h('div', { class: 's-desc' }, desc) : null), control);
}

function select(options, value, onChange) {
  const el = h('select', { class: 'select', style: { width: 'auto', minWidth: '220px' } }, options.map(([v, label]) => h('option', { value: v }, label)));
  el.value = value;
  el.addEventListener('change', () => onChange(el.value));
  return el;
}

function keyEditor() {
  const grid = h('div', { class: 'keys-grid' });
  for (const [id, label] of ACTIONS) {
    const combos = bindingsFor(id);
    const chips = h('div', { class: 'key-chips' });
    const chip = (combo, index) => {
      const b = h('button', { class: `key-chip ${combo ? '' : 'empty'}`, title: 'Click, then press the new keys' }, combo ? prettyCombo(combo) : 'none');
      b.addEventListener('click', () => record(b, index));
      return b;
    };
    combos.forEach((c, i) => chips.append(chip(c, i)));
    if (!combos.length) chips.append(chip(null, 0));
    if (combos.length === 1) {
      const add = h('button', { class: 'key-chip empty', title: 'Add another shortcut' }, '+');
      add.addEventListener('click', () => record(add, 1));
      chips.append(add);
    }
    const reset = isCustom(id)
      ? iconBtn('refresh', 'Back to default', () => save({ keybinds: withoutCustom(id) }), 'small')
      : h('span', { style: { width: '28px' } });

    function record(button, index) {
      capture.active = true;
      button.classList.add('listening');
      button.textContent = 'Press keys…';
      const done = () => {
        capture.active = false;
        document.removeEventListener('keydown', onKey, true);
        document.removeEventListener('mousedown', cancel, true);
      };
      const cancel = () => {
        done();
        button.classList.remove('listening');
        refreshKeys();
      };
      const onKey = (e) => {
        e.preventDefault();
        e.stopPropagation();
        if (e.key === 'Escape') return cancel();
        if (e.key === 'Backspace') {
          done();
          save({ keybinds: withBinding(id, index, null).map });
          return;
        }
        const combo = comboOf(e);
        if (!combo) return; // waiting for the main key after modifiers
        done();
        const { map, moved } = withBinding(id, index, combo);
        save({ keybinds: map }, moved ? `${prettyCombo(combo)} now does “${label}” (removed from “${labelOf(moved)}”)` : null);
      };
      document.addEventListener('keydown', onKey, true);
      setTimeout(() => document.addEventListener('mousedown', cancel, true), 0);
    }
    grid.append(h('div', { class: 'k-label' }, label), chips, reset);
  }
  return grid;
}

let refreshKeys = () => {};

function renderSettings(container) {
  const view = h('div', { class: 'view' });
  const scroll = h('div', { class: 'view-scroll' });
  view.append(scroll);
  container.append(view);
  const page = h('div', { class: 'page' });
  scroll.append(page);
  let toolsCard = h('div');

  function draw() {
    const s = store.settings;
    const libraryCard = h('div', { class: 'card' },
      h('h3', null, icon('music'), 'Music folders'),
      h('p', { class: 'card-sub' }, 'Every song in these folders (and their sub-folders) is in your library. Changes on disk show up automatically.'),
      store.folders.length
        ? store.folders.map((f) => h('div', { class: 'folder-row' }, icon('folder'),
            h('div', { class: 'grow' }, h('div', { class: 'ellipsis', title: f }, f),
              h('div', { class: 'faint', style: { fontSize: '12px' } }, plural(store.tracks.filter((t) => t.path.toLowerCase().startsWith(f.toLowerCase())).length, 'song'))),
            iconBtn('folderOpen', 'Open folder', () => api.openFolder(f).catch(toastError)),
            iconBtn('x', 'Remove from library', async () => {
              const ok = await confirmDialog({ title: 'Remove this folder?', message: 'Its songs disappear from Playr. Nothing is deleted from your disk, and play counts come back if you add it again.', confirm: 'Remove', danger: true });
              if (!ok) return;
              try { setSettings(await api.removeLibraryFolder(f)); } catch (e) { toastError(e); }
            })))
        : h('div', { class: 'faint', style: { marginBottom: '10px' } }, 'No folders yet.'),
      h('div', { class: 'helper-row', style: { marginTop: '6px' } },
        btn('Add music folder', { cls: 'primary', icon: 'folderPlus', onClick: async () => { const ns = await addLibraryFolderFlow(); if (ns) setSettings(ns); } }),
        btn('Rescan now', { icon: 'refresh', onClick: () => api.rescan().then((r) => toast(`Scan done — ${plural(r.total, 'song')}`, { type: 'success' })).catch(toastError) })));

    const playlistsCard = h('div', { class: 'card' },
      h('h3', null, icon('folder'), 'Folder playlists'),
      h('p', { class: 'card-sub' }, 'A folder playlist shows exactly what\'s in its folders — one or several. Add or delete files there and the playlist follows.'),
      store.playlists.length
        ? store.playlists.map((p) => h('div', { class: 'folder-row', style: { display: 'block' } },
            h('div', { style: { display: 'flex', alignItems: 'center', gap: '12px' } }, icon('folder'),
              h('div', { class: 'grow ellipsis' }, h('b', null, p.name), h('span', { class: 'faint' }, ` · ${plural(p.trackIds.length, 'song')} · ${plural(p.folders.length, 'folder')}`)),
              btn('Add folder', { cls: 'small', icon: 'folderPlus', onClick: () => addFoldersToPlaylist(p) }),
              iconBtn('external', 'Open playlist', () => go('playlist', p.id)),
              iconBtn('x', 'Remove playlist', () => removePlaylist(p))),
            h('div', { class: 'pl-folder-list' },
              p.folders.map((f) => h('div', { class: 'pl-folder' },
                h('span', { class: 'grow', title: f.path, style: f.exists ? null : { color: 'var(--warn)' } }, f.exists ? f.path : `${f.path} (missing)`),
                h('span', { class: 'faint' }, `${f.songs} songs`),
                h('span', { class: 'faint' }, 'Sub-folders'),
                toggle(f.recursive, (v) => api.setPlaylistFolderRecursive(p.id, f.path, v).catch(toastError)),
                p.folders.length > 1 ? iconBtn('x', 'Remove this folder from the playlist', () => removePlaylistFolder(p, f.path), 'small') : h('span', { style: { width: '28px' } }))))))
        : h('div', { class: 'faint', style: { marginBottom: '10px' } }, 'No folder playlists yet.'),
      h('div', { class: 'helper-row', style: { marginTop: '6px' } },
        btn('New playlist from folders…', { cls: 'primary', icon: 'folderPlus', onClick: addPlaylistFlow }),
        btn('Make every sub-folder a playlist…', { icon: 'folder', onClick: addSubfolderPlaylistsFlow })));

    const bandsCard = h('div', { class: 'card' },
      h('h3', null, icon('bands'), 'Bands'),
      h('p', { class: 'card-sub' }, 'Playr reads the band from file names written like “ALESTORM chomp chomp” (band in capitals, song after it). “Band - Song” names work too.'),
      setting('Prefer the Artist tag', 'Use the Artist tag inside the file instead of the file name when a file has one.',
        toggle(s.preferTagArtist, (v) => save({ preferTagArtist: v }))),
      h('div', { class: 'setting', style: { display: 'block' } },
        h('div', { class: 's-title' }, 'Merged bands'),
        h('div', { class: 's-desc', style: { marginBottom: '8px' } }, 'Band names you told Playr to treat as another band.'),
        store.aliases.length
          ? store.aliases.map((a) => h('div', { class: 'alias-row' }, icon('merge'),
              h('div', { class: 'grow' }, h('b', null, a.aliasKey), h('span', { class: 'muted' }, ' is shown as '), h('b', null, a.targetName)),
              btn('Undo', { cls: 'small', onClick: () => api.unmergeBand(a.aliasKey).catch(toastError) })))
          : h('div', { class: 'faint' }, 'None. Merge typo variants from the Bands page.')));

    const playbackCard = h('div', { class: 'card' },
      h('h3', null, icon('sparkles'), 'Shuffle & ratings'),
      setting('Smart shuffle', 'Songs you like (higher rating) come up sooner and more often. Turn off for a completely random order.',
        toggle(s.smartShuffle, (v) => save({ smartShuffle: v }))),
      h('div', { class: 'notice', style: { marginTop: '8px' } }, icon('info'), h('div', null,
        h('b', null, 'How ratings work: '),
        'every song starts at 3★. Listening to 80% or more counts as a play and pushes the rating up; skipping early pulls it down (the earlier, the more). Recent listening counts most, so ratings follow your taste over time. Set stars yourself any time — listening keeps nudging them.')));

    const downloadsCard = h('div', { class: 'card' },
      h('h3', null, icon('download'), 'Downloads & converting'),
      setting('File names', 'Used when downloading and when renaming files from their tags.',
        select([['band_title', 'BAND song name (ALESTORM drink)'], ['band_dash_title', 'Band - Song (Alestorm - Drink)'], ['title', 'Song name only']],
          s.nameStyle, (v) => save({ nameStyle: v }))),
      setting('Download format', 'MP3 plays everywhere. “Original” keeps YouTube\'s audio as-is (M4A/Opus) — no quality loss.',
        select([['mp3', 'MP3'], ['original', 'Original quality']], s.downloadFormat, (v) => save({ downloadFormat: v }))),
      setting('MP3 quality', 'For downloads and conversions.',
        select([['v0', 'Best (VBR ~245 kbps)'], ['320', '320 kbps'], ['256', '256 kbps'], ['192', '192 kbps'], ['128', '128 kbps']], s.mp3Quality, (v) => save({ mp3Quality: v }))),
      setting('Embed cover art', 'Save the album art into downloaded files.', toggle(s.embedCover, (v) => save({ embedCover: v }))),
      setting(`Move originals to the ${trashName()} after converting`, 'So converted songs don\'t show up twice. Stats move to the new MP3.',
        toggle(s.deleteOriginalAfterConvert, (v) => save({ deleteOriginalAfterConvert: v }))));

    const SHAPES = [['rounded', 'Rounded', '12px'], ['soft', 'Soft', '6px'], ['sharp', 'Sharp', '2px'], ['square', 'Square', '0']];
    const zoomLabel = h('span', { class: 'faint', style: { minWidth: '3.5em', textAlign: 'right' } }, `${Math.round((s.uiZoom || 1) * 100)}%`);
    const zoomRange = h('input', { type: 'range', min: '60', max: '200', step: '5', value: String(Math.round((s.uiZoom || 1) * 100)) });
    zoomRange.addEventListener('input', () => { zoomLabel.textContent = `${zoomRange.value}%`; });
    zoomRange.addEventListener('change', () => {
      const z = applyZoom(Number(zoomRange.value) / 100);
      save({ uiZoom: z });
    });
    const lookCard = h('div', { class: 'card' },
      h('h3', null, icon('sparkles'), 'Look'),
      setting('Accent colour', null, h('div', { class: 'swatches' }, ACCENTS.map(([name, bg]) => {
        const sw = h('button', { class: `swatch ${s.accent === name ? 'on' : ''}`, title: name, 'aria-label': `${name} accent`, style: { background: bg } });
        sw.addEventListener('click', () => save({ accent: name }));
        return sw;
      }))),
      setting('Corners', 'How round buttons, cards and panels are.', h('div', { class: 'shape-swatches' }, SHAPES.map(([id, label, r]) => {
        const opt = h('button', { class: `shape-opt ${s.shape === id || (!s.shape && id === 'rounded') ? 'on' : ''}`, style: { borderRadius: r } },
          h('span', { class: 'demo', style: { borderRadius: r } }), label);
        opt.addEventListener('click', () => save({ shape: id }));
        return opt;
      }))),
      setting('Interface size', 'Makes everything bigger or smaller (also Ctrl + / Ctrl −). Panels and list columns can be resized by dragging their edges.',
        h('div', { class: 'range-row' }, zoomRange, zoomLabel)));

    const keysCard = h('div', { class: 'card' },
      h('h3', null, icon('settings'), 'Keyboard shortcuts'),
      h('p', { class: 'card-sub' }, 'Click a shortcut and press the keys you want. Backspace removes it, Esc cancels. “+” adds a second shortcut for the same thing.'),
      keyEditor(),
      h('div', { class: 'helper-row', style: { marginTop: '12px' } },
        btn('Reset all to defaults', { cls: 'small', icon: 'refresh', onClick: () => save({ keybinds: {} }, 'Shortcuts reset') })),
      h('p', { class: 'faint', style: { marginTop: '16px', marginBottom: 0, fontSize: '12px' } },
        `Playr ${store.version || ''} · data stored in `, h('a', { href: '#', onClick: (e) => { e.preventDefault(); api.openFolder(store.dataDir).catch(toastError); } }, store.dataDir || 'app data')));

    page.replaceChildren(
      h('h1', { class: 'page-title' }, 'Settings'),
      h('p', { class: 'page-sub' }, 'Everything is saved as soon as you change it.'),
      libraryCard, playlistsCard, bandsCard, playbackCard, downloadsCard, toolsCard, lookCard, keysCard);
  }

  async function loadTools() {
    const card = h('div', { class: 'card' }, h('h3', null, icon('settings'), 'Tools'),
      h('p', { class: 'card-sub' }, 'yt-dlp streams and downloads from YouTube Music; ffmpeg converts audio. Playr finds them automatically.'),
      h('div', { style: { display: 'flex', alignItems: 'center', gap: '10px' } }, h('div', { class: 'spinner' }), 'Checking…'));
    toolsCard.replaceWith(card);
    toolsCard = card;
    let status;
    try {
      status = await api.checkTools();
    } catch (e) {
      toastError(e);
      return;
    }
    store.hasYtdlp = !!status.find((t) => t.name === 'yt-dlp')?.path;
    store.hasFfmpeg = !!status.find((t) => t.name === 'ffmpeg')?.path;
    const rows = status.map((t) => {
      const key = t.name === 'yt-dlp' ? 'ytdlpPath' : 'ffmpegPath';
      const pick = btn('Locate…', {
        cls: 'small',
        onClick: async () => {
          const p = await api.pickFile(`Where is ${t.name}?`).catch(toastError);
          if (!p) return;
          await save({ [key]: p }, `${t.name} location saved`);
          loadTools();
        },
      });
      return h('div', { class: 'tool-row' },
        t.path ? h('span', { class: 'ok' }, icon('checkCircle')) : h('span', { class: 'bad' }, icon('alert')),
        h('div', { class: 'grow' },
          h('div', null, h('b', null, t.name), t.version ? h('span', { class: 'muted' }, `  ${t.version}`) : null),
          t.path
            ? h('div', { class: 'faint ellipsis', style: { fontSize: '12px' }, title: t.path }, t.path)
            : h('div', { style: { fontSize: '12.5px', marginTop: '4px' } }, 'Not found. Install it with ', h('code', null, t.installHint), ', then click Re-check.')),
        h('div', { class: 'helper-row' }, pick,
          store.settings[key] ? btn('Auto', { cls: 'small ghost', title: 'Find automatically', onClick: async () => { await save({ [key]: null }); loadTools(); } }) : null));
    });
    const update = btn('Update yt-dlp', {
      cls: 'small',
      icon: 'refresh',
      disabled: !store.hasYtdlp,
      onClick: async () => {
        update.disabled = true;
        try {
          const out = await api.updateYtdlp();
          toast(out.split('\n').filter(Boolean).pop() || 'Done', { type: 'info', timeout: 8000 });
        } catch (e) {
          toastError(e);
        } finally {
          update.disabled = false;
        }
      },
    });
    const card2 = h('div', { class: 'card' }, h('h3', null, icon('settings'), 'Tools'),
      h('p', { class: 'card-sub' }, 'yt-dlp streams and downloads from YouTube Music; ffmpeg converts audio. Playr finds them automatically.'),
      rows,
      h('div', { class: 'helper-row', style: { marginTop: '10px' } }, btn('Re-check', { cls: 'small', icon: 'refresh', onClick: loadTools }), update),
      h('p', { class: 'field-hint', style: { marginBottom: 0 } }, 'If YouTube playback stops working one day, updating yt-dlp usually fixes it.'));
    toolsCard.replaceWith(card2);
    toolsCard = card2;
  }

  refreshKeys = () => draw();
  draw();
  loadTools();
  // Redraw when a setting changes (keyboard shortcuts, corners, …), keeping the scroll position.
  const offSettings = on('settings', () => {
    const top = scroll.scrollTop;
    draw();
    scroll.scrollTop = top;
  });
  return {
    update() {
      draw();
    },
    destroy() {
      offSettings();
    },
  };
}

registerView('settings', renderSettings);
