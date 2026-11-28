// Save a YouTube Music song to a folder with yt-dlp.
import { api } from '../api.js';
import { store, emit } from '../store.js';
import { h, check } from '../dom.js';
import { icon } from '../icons.js';
import { openModal } from '../components/modal.js';
import { toast, toastError } from '../components/toast.js';
import { formatName, bandKey, norm, fmtTime } from '../util.js';
import { folderOptions, folderPicker } from './folders.js';

/** Finds songs in the library that look like this online result. */
export function findInLibrary(r) {
  const key = bandKey(r.artist);
  const title = norm(r.title).replace(/\s*\(.*?\)\s*/g, ' ').trim();
  if (!title) return null;
  return store.tracks.find((t) => t.bandKey === key && norm(t.title).includes(title)) || null;
}

export async function openDownload(result) {
  if (!store.hasYtdlp) {
    toast('yt-dlp is needed for downloading but wasn\'t found. See Settings → Tools.', { type: 'error' });
    return;
  }
  const options = await folderOptions();
  if (!options.length) {
    toast('Add a music folder first (Settings → Library folders).', { type: 'error' });
    return;
  }
  const s = store.settings;
  const style = s.nameStyle || 'band_title';
  const initialFolder = options.find((o) => o.path === s.downloadFolder)?.path || options.find((o) => o.kind === 'library')?.path || options[0].path;

  const nameInput = h('input', { class: 'input', value: formatName(result.artist, result.title, style), spellcheck: 'false', autofocus: true });
  const artistInput = h('input', { class: 'input', value: result.artist || '' });
  const titleInput = h('input', { class: 'input', value: result.title || '' });
  const albumInput = h('input', { class: 'input', value: result.album || '' });
  let format = s.downloadFormat === 'original' ? 'original' : 'mp3';
  let embedCover = s.embedCover !== false;
  let nameTouched = false;
  nameInput.addEventListener('input', () => { nameTouched = true; refresh(); });
  const syncName = () => {
    if (!nameTouched) nameInput.value = formatName(artistInput.value, titleInput.value, style);
    refresh();
  };
  artistInput.addEventListener('input', syncName);
  titleInput.addEventListener('input', syncName);

  const picker = folderPicker(options, initialFolder);
  picker.onChange = () => refresh();
  const preview = h('div', { class: 'name-preview' });
  const ext = () => (format === 'mp3' ? 'mp3' : 'm4a / opus');
  const refresh = () => {
    const folder = picker.value;
    const sep = folder.includes('\\') ? '\\' : '/';
    preview.replaceChildren('Saves as ', h('b', null, `${nameInput.value.trim() || 'untitled'}.${ext()}`), ` in ${folder}${sep}`);
  };

  const seg = h('div', { class: 'segmented' });
  const segBtn = (value, label) => {
    const b = h('button', { type: 'button', class: format === value ? 'on' : '' }, label);
    b.addEventListener('click', () => {
      format = value;
      seg.querySelectorAll('button').forEach((x) => x.classList.toggle('on', x === b));
      refresh();
    });
    return b;
  };
  seg.append(segBtn('mp3', 'MP3'), segBtn('original', 'Original quality (no re-encode)'));

  const existing = findInLibrary(result);
  const thumb = h('img', { src: result.thumbnailLarge || result.thumbnail || '', alt: '' });
  thumb.onerror = () => thumb.remove();
  const body = h(
    'div',
    { style: { display: 'flex', flexDirection: 'column', gap: '16px' } },
    h('div', { class: 'dl-head' }, thumb,
      h('div', { class: 'grow' },
        h('div', { style: { fontWeight: 700, fontSize: '15px' } }, result.title),
        h('div', { class: 'muted' }, [result.artist, result.album, result.duration ? fmtTime(result.duration) : null].filter(Boolean).join(' · ')))),
    existing
      ? h('div', { class: 'notice warn' }, icon('alert'), h('div', null, 'You may already have this: ', h('b', null, existing.fileName)))
      : null,
    h('div', { class: 'field' }, h('label', null, 'File name'), nameInput,
      h('div', { class: 'field-hint' }, 'Pre-filled in your “BAND NAME song name” style.')),
    h('div', { class: 'field' }, h('label', null, 'Save to folder'), picker.el),
    preview,
    h('div', { class: 'field' }, h('label', null, 'Format'), seg),
    h('details', null,
      h('summary', { style: { cursor: 'pointer', color: 'var(--text-2)', fontWeight: 600, fontSize: '12.5px' } }, 'Tags written into the file'),
      h('div', { style: { display: 'flex', flexDirection: 'column', gap: '12px', marginTop: '12px' } },
        h('div', { class: 'field-row' }, h('div', { class: 'field' }, h('label', null, 'Artist'), artistInput), h('div', { class: 'field' }, h('label', null, 'Title'), titleInput)),
        h('div', { class: 'field' }, h('label', null, 'Album'), albumInput),
        check('Embed cover art', embedCover, (v) => (embedCover = v)))),
  );
  refresh();
  openModal({
    title: 'Download song',
    body,
    wide: true,
    actions: [
      { label: 'Cancel' },
      {
        label: 'Download',
        primary: true,
        icon: 'download',
        onClick: async () => {
          const fileName = nameInput.value.trim();
          if (!fileName) {
            nameInput.focus();
            return false;
          }
          try {
            await api.ytDownload({
              videoId: result.videoId,
              fileName,
              folder: picker.value,
              format,
              title: titleInput.value.trim(),
              artist: artistInput.value.trim(),
              album: albumInput.value.trim() || null,
              coverUrl: result.thumbnailLarge || null,
              embedCover,
            });
            store.settings.downloadFolder = picker.value;
            store.settings.downloadFormat = format;
            toast(`Downloading “${fileName}”…`, { action: { label: 'Show progress', onClick: () => emit('open-jobs') } });
            return true;
          } catch (e) {
            toastError(e, 'Download failed');
            return false;
          }
        },
      },
    ],
  });
}
