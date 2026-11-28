// Things you can do with songs, bands and playlists (used by menus, buttons and shortcuts).
import { api } from './api.js';
import { store, patchStats } from './store.js';
import { player, localItem } from './player.js';
import { toast, toastError } from './components/toast.js';
import { openModal, confirmDialog, promptDialog } from './components/modal.js';
import { coverPicker } from './components/coverpicker.js';
import { closeMenus } from './components/menu.js';
import { h } from './dom.js';
import { icon } from './icons.js';
import { plural } from './util.js';
import { go } from './router.js';
import { openTagEditor } from './dialogs/tags.js';
import { openConvert } from './dialogs/convert.js';
import { openTrackInfo } from './dialogs/info.js';
import { openMergeBand } from './dialogs/merge.js';
import { pickFolderDialog } from './dialogs/folders.js';
import { bindingsFor, prettyCombo } from './keys.js';

const keyHint = (id) => (bindingsFor(id)[0] ? prettyCombo(bindingsFor(id)[0]) : '');

const stem = (name) => name.replace(/\.[^.]+$/, '');
export const trashName = () => (store.platform === 'windows' ? 'Recycle Bin' : 'Trash');

/** Plays `list` starting at `index` (respects the shuffle button). */
export function playFrom(list, index, context) {
  player.playIds(list.map((t) => t.id), { start: index, shuffle: player.state.shuffle, context, manual: true });
}

export function shuffleBand(band) {
  if (!band?.tracks.length) return;
  player.shuffleIds(band.tracks.map((t) => t.id), { type: 'band', key: band.key, label: band.name });
}

export function shufflePlaylist(pl) {
  if (!pl?.trackIds.length) return;
  player.shuffleIds(pl.trackIds, { type: 'playlist', key: pl.id, label: pl.name });
}

function report(result, verb, noun = 'song') {
  if (result.done) toast(`${verb} ${plural(result.done, noun)}`, { type: 'success' });
  if (result.errors?.length) {
    toast(`${result.errors.length} failed — ${result.errors[0]}${result.errors.length > 1 ? ' …' : ''}`, { type: 'error' });
  }
}

export async function rateTracks(ids, rating) {
  try {
    const res = await api.setRating(ids, rating);
    res.forEach((r) => patchStats(r.trackId, r.stats));
    toast(rating ? `Rated ${rating}★ — your listening keeps fine-tuning it` : 'Back to automatic rating', { type: 'success' });
  } catch (e) {
    toastError(e);
  }
}

export async function resetStats(tracks) {
  const ok = await confirmDialog({
    title: 'Reset listening stats?',
    message: `This forgets the play history and rating of ${tracks.length === 1 ? `“${tracks[0].title}”` : plural(tracks.length, 'song')}.`,
    confirm: 'Reset',
    danger: true,
  });
  if (!ok) return;
  try {
    const res = await api.resetStats(tracks.map((t) => t.id));
    res.forEach((r) => patchStats(r.trackId, r.stats));
    toast('Stats reset', { type: 'success' });
  } catch (e) {
    toastError(e);
  }
}

export async function deleteTracks(tracks) {
  const n = tracks.length;
  const ok = await confirmDialog({
    title: n === 1 ? 'Delete this song?' : `Delete ${n} songs?`,
    message:
      n === 1
        ? `“${tracks[0].fileName}” will be moved to the ${trashName()}.`
        : `${n} files will be moved to the ${trashName()}. Their stats are kept in case you restore them.`,
    confirm: `Move to ${trashName()}`,
    danger: true,
    icon: 'trash',
  });
  if (!ok) return;
  try {
    report(await api.deleteTracks(tracks.map((t) => t.id)), 'Deleted');
  } catch (e) {
    toastError(e);
  }
}

export function editTags(ids) {
  openTagEditor(ids);
}

export async function renameTrack(t) {
  const name = await promptDialog({
    title: 'Rename file',
    label: 'File name',
    value: stem(t.fileName),
    suffix: `.${t.ext}`,
    hint: 'Name files like “BAND NAME song name” and Playr groups them by band.',
    confirm: 'Rename',
  });
  if (!name || name === stem(t.fileName)) return;
  try {
    await api.renameTrack(t.id, name);
    toast('Renamed', { type: 'success' });
  } catch (e) {
    toastError(e);
  }
}

export async function moveTracks(tracks, copy, dest) {
  if (!dest) {
    dest = await pickFolderDialog({
      title: `${copy ? 'Copy' : 'Move'} ${tracks.length === 1 ? 'song' : plural(tracks.length, 'song')} to…`,
      confirm: copy ? 'Copy here' : 'Move here',
    });
  }
  if (!dest) return;
  try {
    report(await api.moveTracks(tracks.map((t) => t.id), dest, copy), copy ? 'Copied' : 'Moved');
  } catch (e) {
    toastError(e);
  }
}

function ratingMenu(ids, tracks) {
  const manual = tracks.length === 1 ? tracks[0].stats.manualRating : null;
  return [
    {
      render: () => {
        const row = h('div', { class: 'menu-stars' });
        const buttons = [];
        const paint = (v) => buttons.forEach((b, i) => b.classList.toggle('on', i < v));
        for (let v = 1; v <= 5; v++) {
          const b = h('button', { title: `${v} star${v > 1 ? 's' : ''}` }, icon('star'));
          b.addEventListener('mouseenter', () => paint(v));
          b.addEventListener('click', () => {
            closeMenus();
            rateTracks(ids, v);
          });
          buttons.push(b);
          row.append(b);
        }
        row.addEventListener('mouseleave', () => paint(manual || 0));
        paint(manual || 0);
        return row;
      },
    },
    { label: 'Automatic (learn from my listening)', icon: 'sparkles', onClick: () => rateTracks(ids, null) },
  ];
}

function folderSubmenu(tracks, copy) {
  const seen = new Set();
  const items = [];
  const add = (path, label, ic) => {
    const key = path.toLowerCase();
    if (seen.has(key)) return;
    seen.add(key);
    items.push({ label, icon: ic, title: path, onClick: () => moveTracks(tracks, copy, path) });
  };
  store.playlists.forEach((p) => p.folders.forEach((f) => add(f.path, p.folders.length > 1 ? `${p.name} › ${f.path.split(/[\\/]/).pop()}` : p.name, 'folder')));
  store.folders.forEach((f) => add(f, f.split(/[\\/]/).pop() || f, 'music'));
  if (items.length) items.push('-');
  items.push({ label: 'Choose another folder…', icon: 'folderOpen', onClick: () => moveTracks(tracks, copy) });
  return items;
}

export function trackMenu(tracks, { list, context } = {}) {
  const ids = tracks.map((t) => t.id);
  const single = tracks.length === 1 ? tracks[0] : null;
  const convertible = tracks.filter((t) => t.ext !== 'mp3');
  const selectionCtx = { type: 'selection', label: 'Selected songs' };
  return [
    {
      label: single ? 'Play' : `Play ${tracks.length} songs`,
      icon: 'play',
      onClick: () => (single && list ? playFrom(list, list.indexOf(single), context) : player.playIds(ids, { start: 0, context: selectionCtx })),
    },
    !single && { label: 'Shuffle these', icon: 'shuffle', onClick: () => player.shuffleIds(ids, selectionCtx) },
    {
      label: 'Play next',
      icon: 'playNext',
      onClick: () => {
        player.playNext(ids.map(localItem));
        toast(single ? `“${single.title}” plays next` : `${tracks.length} songs play next`);
      },
    },
    {
      label: 'Add to queue',
      icon: 'addQueue',
      onClick: () => {
        player.enqueue(ids.map(localItem));
        toast(single ? `Added “${single.title}” to the queue` : `Added ${tracks.length} songs to the queue`);
      },
    },
    '-',
    { label: single ? 'Edit tags…' : `Edit tags of ${tracks.length} songs…`, icon: 'tag', hint: keyHint('editTags'), onClick: () => editTags(ids) },
    single && { label: 'Rename file…', icon: 'rename', onClick: () => renameTrack(single) },
    {
      label: convertible.length > 1 ? `Convert ${convertible.length} to MP3…` : 'Convert to MP3…',
      icon: 'convert',
      disabled: !convertible.length,
      title: convertible.length ? '' : 'Already MP3',
      onClick: () => openConvert(convertible.map((t) => t.id)),
    },
    { label: 'Rating', icon: 'star', submenu: () => ratingMenu(ids, tracks) },
    '-',
    { label: 'Move to folder', icon: 'folderMove', submenu: () => folderSubmenu(tracks, false) },
    { label: 'Copy to folder', icon: 'copy', submenu: () => folderSubmenu(tracks, true) },
    single && { label: 'Show in folder', icon: 'folderOpen', onClick: () => api.reveal(single.path).catch(toastError) },
    single && single.bandKey && { label: `Go to ${single.band}`, icon: 'band', onClick: () => go('band', single.bandKey) },
    single && { label: 'Song info & stats', icon: 'info', onClick: () => openTrackInfo(single.id) },
    '-',
    { label: 'Reset listening stats', icon: 'refresh', onClick: () => resetStats(tracks) },
    { label: single ? 'Delete file' : `Delete ${tracks.length} files`, icon: 'trash', danger: true, hint: keyHint('deleteSongs'), onClick: () => deleteTracks(tracks) },
  ].filter(Boolean);
}

export function bandMenu(band) {
  const ids = band.tracks.map((t) => t.id);
  const ctx = { type: 'band', key: band.key, label: band.name };
  return [
    { label: `Shuffle ${band.name}`, icon: 'shuffle', onClick: () => shuffleBand(band) },
    { label: 'Play in order', icon: 'play', onClick: () => player.playIds(ids, { context: ctx }) },
    { label: 'Play next', icon: 'playNext', onClick: () => { player.playNext(ids.map(localItem)); toast(`${band.name} plays next`); } },
    { label: 'Add to queue', icon: 'addQueue', onClick: () => { player.enqueue(ids.map(localItem)); toast(`Added ${plural(ids.length, 'song')} to the queue`); } },
    '-',
    { label: 'Open band page', icon: 'band', onClick: () => go('band', band.key) },
    !band.unknown && { label: 'Merge into another band…', icon: 'merge', onClick: () => openMergeBand(band) },
    { label: `Edit tags of all ${band.count} songs…`, icon: 'tag', onClick: () => editTags(ids) },
  ].filter(Boolean);
}

export function playlistMenu(pl) {
  const ctx = { type: 'playlist', key: pl.id, label: pl.name };
  const folderName = (p) => p.split(/[\\/]/).pop() || p;
  const allRecursive = pl.folders.every((f) => f.recursive);
  return [
    { label: 'Shuffle', icon: 'shuffle', onClick: () => shufflePlaylist(pl) },
    { label: 'Play in order', icon: 'play', onClick: () => player.playIds(pl.trackIds, { context: ctx }) },
    { label: 'Add to queue', icon: 'addQueue', onClick: () => { player.enqueue(pl.trackIds.map(localItem)); toast(`Added ${plural(pl.trackIds.length, 'song')} to the queue`); } },
    '-',
    { label: 'Add folders to this playlist…', icon: 'folderPlus', onClick: () => addFoldersToPlaylist(pl) },
    pl.folders.length === 1
      ? { label: 'Open folder', icon: 'folderOpen', onClick: () => api.openFolder(pl.path).catch(toastError) }
      : { label: 'Open folder', icon: 'folderOpen', submenu: () => pl.folders.map((f) => ({ label: folderName(f.path), icon: 'folder', title: f.path, onClick: () => api.openFolder(f.path).catch(toastError) })) },
    pl.folders.length > 1 && {
      label: 'Remove a folder',
      icon: 'x',
      submenu: () => pl.folders.map((f) => ({ label: folderName(f.path), icon: 'folder', title: f.path, onClick: () => removePlaylistFolder(pl, f.path) })),
    },
    {
      label: allRecursive ? 'Ignore sub-folders' : 'Include sub-folders',
      icon: 'folder',
      onClick: () => Promise.all(pl.folders.map((f) => api.setPlaylistFolderRecursive(pl.id, f.path, !allRecursive))).catch(toastError),
    },
    '-',
    { label: 'Choose picture…', icon: 'image', onClick: () => choosePlaylistImage(pl) },
    { label: 'Find a picture online…', icon: 'search', onClick: () => findPlaylistImage(pl) },
    pl.image && { label: 'Use song covers again', icon: 'refresh', onClick: () => api.setPlaylistImage(pl.id, null).catch(toastError) },
    { label: 'Rename playlist…', icon: 'rename', onClick: () => renamePlaylist(pl) },
    '-',
    { label: 'Remove playlist', icon: 'x', danger: true, title: 'The folders and their files are not touched', onClick: () => removePlaylist(pl) },
  ].filter(Boolean);
}

export async function addFoldersToPlaylist(pl) {
  const paths = await api.pickFolders(`Add folders to “${pl.name}” (you can pick several)`).catch(toastError);
  if (!paths?.length) return;
  try {
    await api.addPlaylistFolders(pl.id, paths);
    toast(`Added ${plural(paths.length, 'folder')} to “${pl.name}”`, { type: 'success' });
  } catch (e) {
    toastError(e);
  }
}

export async function removePlaylistFolder(pl, path) {
  try {
    await api.removePlaylistFolder(pl.id, path);
  } catch (e) {
    toastError(e);
  }
}

export async function choosePlaylistImage(pl) {
  const path = await api.pickFile('Choose a picture for the playlist', true).catch(toastError);
  if (!path) return;
  try {
    await api.setPlaylistImage(pl.id, path);
  } catch (e) {
    toastError(e);
  }
}

export function findPlaylistImage(pl) {
  const m = openModal({
    title: `Picture for “${pl.name}”`,
    sub: 'Search for any band, album or artwork.',
    wide: true,
    body: coverPicker({
      artist: pl.name,
      onPick: async (path) => {
        try {
          await api.setPlaylistImage(pl.id, path);
          m.close();
        } catch (e) {
          toastError(e);
        }
      },
    }),
  });
}

export async function renamePlaylist(pl) {
  const name = await promptDialog({ title: 'Rename playlist', label: 'Name', value: pl.name, hint: 'Only the name in Playr changes — the folders keep their names.' });
  if (!name) return;
  try {
    await api.renamePlaylist(pl.id, name);
  } catch (e) {
    toastError(e);
  }
}

export async function removePlaylist(pl) {
  const ok = await confirmDialog({
    title: `Remove “${pl.name}”?`,
    message: 'The playlist disappears from Playr. Its folders and songs stay on your disk.',
    confirm: 'Remove playlist',
    danger: true,
  });
  if (!ok) return;
  try {
    await api.removePlaylist(pl.id);
    go('songs', null, { replace: true });
  } catch (e) {
    toastError(e);
  }
}

/** "+ Add folder playlist" flow. */
export async function addPlaylistFlow() {
  const paths = await api.pickFolders('Choose one or more folders for the playlist (Ctrl-click to pick several)').catch(toastError);
  if (!paths?.length) return;
  let name = null;
  if (paths.length > 1) {
    name = await promptDialog({ title: 'Name the playlist', label: 'Playlist name', value: paths[0].split(/[\\/]/).pop(), hint: `It combines ${paths.length} folders and updates by itself when files change.`, confirm: 'Create' });
    if (!name) return;
  }
  try {
    const id = await api.addPlaylist(paths, true, name);
    toast('Folder playlist added — it updates by itself when files change', { type: 'success' });
    go('playlist', id);
  } catch (e) {
    toastError(e);
  }
}

export async function addSubfolderPlaylistsFlow() {
  const parent = await api.pickFolder('Choose a folder — each sub-folder becomes a playlist').catch(toastError);
  if (!parent) return;
  try {
    const n = await api.addSubfolderPlaylists(parent);
    toast(n ? `Added ${plural(n, 'playlist')}` : 'No new sub-folders with songs found', { type: n ? 'success' : 'info' });
  } catch (e) {
    toastError(e);
  }
}

export async function addLibraryFolderFlow() {
  const path = await api.pickFolder('Choose a music folder').catch(toastError);
  if (!path) return null;
  try {
    const s = await api.addLibraryFolder(path);
    toast('Folder added — scanning your music…', { type: 'success' });
    return s;
  } catch (e) {
    toastError(e);
    return null;
  }
}

export { openTrackInfo, openMergeBand };
