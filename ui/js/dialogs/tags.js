// Tag editor for one or many songs.
import { api, coverOf } from '../api.js';
import { store } from '../store.js';
import { h, check, btn } from '../dom.js';
import { icon } from '../icons.js';
import { openModal } from '../components/modal.js';
import { toast, toastError } from '../components/toast.js';
import { formatName, plural } from '../util.js';
import { coverPicker } from '../components/coverpicker.js';

const FIELDS = [
  { key: 'title', label: 'Title' },
  { key: 'artist', label: 'Artist / band' },
  { key: 'album', label: 'Album' },
  { key: 'albumArtist', label: 'Album artist' },
  { key: 'genre', label: 'Genre' },
  { key: 'year', label: 'Year' },
  { key: 'track', label: 'Track #' },
  { key: 'comment', label: 'Comment' },
];

const stem = (name) => name.replace(/\.[^.]+$/, '');

function common(items, key) {
  const vals = items.map((it) => {
    const v = it.info[key];
    return v == null ? '' : String(v);
  });
  return vals.every((v) => v === vals[0]) ? { value: vals[0], mixed: false } : { value: '', mixed: true };
}

export async function openTagEditor(ids) {
  let items;
  try {
    items = await api.readTags(ids);
  } catch (e) {
    toastError(e, "Couldn't read tags");
    return;
  }
  if (!items.length) return;
  const single = items.length === 1 ? items[0] : null;
  const writable = items.filter((i) => i.writable);
  const coverWritable = items.every((i) => i.coverWritable);
  const style = store.settings.nameStyle || 'band_title';

  const inputs = {};
  const fieldEl = (f) => {
    const { value, mixed } = common(items, f.key);
    const input = h('input', {
      class: 'input',
      value,
      placeholder: mixed ? 'Different in each file — leave empty to keep' : '',
      spellcheck: 'false',
    });
    input.dataset.orig = value;
    input.dataset.mixed = mixed ? '1' : '';
    input.addEventListener('input', () => markChanged(input));
    inputs[f.key] = input;
    return h('div', { class: 'field' }, h('label', null, f.label), input);
  };
  const markChanged = (input) => {
    const changed = input.dataset.mixed ? input.value !== '' : input.value !== input.dataset.orig;
    input.classList.toggle('changed', changed);
    updatePreview();
  };
  const setField = (key, value) => {
    inputs[key].value = value;
    markChanged(inputs[key]);
  };

  // --- cover art --------------------------------------------------------------------------
  let cover = 'keep';
  const firstTrack = store.byId.get(items[0].id);
  const art = h('div', { class: 'art' }, icon('image'));
  const showCover = (src) => {
    art.querySelector('img')?.remove();
    if (src) {
      const img = new Image();
      img.src = src;
      img.onerror = () => img.remove();
      art.append(img);
    }
  };
  if (items[0].info.hasCover && firstTrack) showCover(coverOf(firstTrack));
  const coverNote = h('div', { class: 'field-hint' }, single ? '' : 'Applies to all selected songs');
  const coverButtons = h(
    'div',
    { class: 'helper-row' },
    btn('Change…', {
      cls: 'small',
      icon: 'image',
      disabled: !coverWritable,
      onClick: async () => {
        const path = await api.pickFile('Choose cover art', true).catch(toastError);
        if (!path) return;
        cover = path;
        showCover(await api.imagePreview(path).catch(() => null));
        coverNote.textContent = 'New cover will be saved';
      },
    }),
    btn('Find online', {
      cls: 'small',
      icon: 'search',
      disabled: !coverWritable,
      title: 'Suggest pictures for this song or artist (or right-click the picture)',
      onClick: () => openSuggestions(),
    }),
    btn('Remove', {
      cls: 'small ghost',
      disabled: !coverWritable,
      onClick: () => {
        cover = 'remove';
        showCover(null);
        coverNote.textContent = 'Cover will be removed';
      },
    }),
  );
  const coverCol = h('div', { class: 'tag-cover' }, art, coverButtons, coverNote,
    !coverWritable ? h('div', { class: 'field-hint' }, 'Cover art can be changed after converting to MP3.') : null);

  // Right-click the picture: look up fitting artwork online.
  let pop = null;
  function openSuggestions() {
    if (!coverWritable) return;
    pop?.remove();
    const it = items[0];
    const artist = (inputs.artist.value || it.info.artist || it.nameBand || '').trim();
    const title = (inputs.title.value || it.info.title || it.nameTitle || '').trim();
    pop = h('div', { class: 'cover-pop' },
      coverPicker({
        artist,
        title,
        onPick: async (path) => {
          cover = path;
          showCover(await api.imagePreview(path).catch(() => null));
          coverNote.textContent = 'New cover will be saved';
          pop?.remove();
          pop = null;
        },
        onClose: () => {
          pop?.remove();
          pop = null;
        },
      }));
    coverCol.append(pop);
  }
  art.title = coverWritable ? 'Right-click to find a picture online' : '';
  art.addEventListener('contextmenu', (e) => {
    e.preventDefault();
    e.stopPropagation();
    openSuggestions();
  });

  // --- file name (single) ---------------------------------------------------------------------
  let nameInput = null;
  if (single) {
    nameInput = h('input', { class: 'input', value: stem(single.fileName), spellcheck: 'false' });
    nameInput.dataset.orig = nameInput.value;
    nameInput.addEventListener('input', () => {
      nameInput.classList.toggle('changed', nameInput.value !== nameInput.dataset.orig);
    });
  }

  // --- helpers ----------------------------------------------------------------------------------
  const fillNames = check('Set artist & title from each file name', false, () => updatePreview(),
    'e.g. “ALESTORM drink.mp3” → artist ALESTORM, title drink');
  const renameFiles = check('Rename files to match their tags', false, () => updatePreview(),
    `Style: ${style === 'band_dash_title' ? 'Band - Title' : style === 'title' ? 'Title only' : 'BAND title'} (change in Settings)`);
  const preview = h('div', { class: 'name-preview hidden' });
  function updatePreview() {
    if (single || !renameFiles.input.checked) {
      preview.classList.add('hidden');
      return;
    }
    const it = items[0];
    const artist = fillNames.input.checked ? it.nameBand || '' : inputs.artist.value || it.info.artist || it.nameBand || '';
    const title = fillNames.input.checked ? it.nameTitle : inputs.title.value || it.info.title || it.nameTitle;
    preview.classList.remove('hidden');
    preview.replaceChildren('Example: ', h('b', null, `${formatName(artist, title, style)}.${it.ext}`));
  }

  const helpers = single
    ? h(
        'div',
        { class: 'helper-row' },
        btn('Fill from file name', {
          cls: 'small',
          icon: 'wand',
          title: 'Use the band and song name from the file name',
          onClick: () => {
            if (single.nameBand) setField('artist', single.nameBand);
            setField('title', single.nameTitle);
          },
        }),
        btn('Name file from tags', {
          cls: 'small',
          icon: 'rename',
          title: 'Build the file name from artist + title',
          onClick: () => {
            const artist = inputs.artist.value || single.nameBand || '';
            const title = inputs.title.value || single.nameTitle;
            nameInput.value = formatName(artist, title, style);
            nameInput.dispatchEvent(new Event('input'));
          },
        }),
      )
    : h('div', { class: 'field' }, fillNames, renameFiles, preview);

  const fieldsCol = h(
    'div',
    { class: 'tag-fields' },
    single
      ? h('div', { class: 'field' }, h('label', null, 'File name'),
          h('div', { style: { display: 'flex', gap: '8px', alignItems: 'center' } }, nameInput, h('span', { class: 'faint' }, `.${single.ext}`)))
      : null,
    fieldEl(FIELDS[0]),
    fieldEl(FIELDS[1]),
    h('div', { class: 'field-row' }, fieldEl(FIELDS[2]), fieldEl(FIELDS[3])),
    h('div', { class: 'field-row three' }, fieldEl(FIELDS[4]), fieldEl(FIELDS[5]), fieldEl(FIELDS[6])),
    fieldEl(FIELDS[7]),
    helpers,
  );

  const notices = [];
  if (writable.length < items.length) {
    notices.push(h('div', { class: 'notice warn' }, icon('alert'),
      h('div', null, `${items.length - writable.length} file(s) can't be edited without ffmpeg. Install it from Settings → Tools.`)));
  }
  const fileList = !single
    ? h('div', { class: 'field' }, h('label', null, `Editing ${plural(items.length, 'song')}`),
        h('div', { class: 'file-list' }, items.slice(0, 50).map((i) => h('div', null, i.fileName)), items.length > 50 ? h('div', null, `…and ${items.length - 50} more`) : null))
    : null;

  const body = h('div', { style: { display: 'flex', flexDirection: 'column', gap: '16px' } },
    notices, fileList, h('div', { class: 'tag-editor' }, coverCol, fieldsCol));

  openModal({
    title: single ? 'Edit tags' : `Edit tags of ${plural(items.length, 'song')}`,
    sub: single ? single.fileName : 'Only the fields you change are written. Everything else stays as it is.',
    body,
    wide: true,
    actions: [
      { label: 'Cancel' },
      {
        label: 'Save',
        primary: true,
        icon: 'check',
        onClick: async () => {
          const edit = {};
          for (const f of FIELDS) {
            const input = inputs[f.key];
            const changed = input.dataset.mixed ? input.value !== '' : input.value !== input.dataset.orig;
            if (changed) edit[f.key] = input.value.trim();
          }
          const req = {
            ids: items.map((i) => i.id),
            edit,
            cover,
            fillFromNames: !single && fillNames.input.checked,
            renameFromTags: !single && renameFiles.input.checked,
            newFileName: single && nameInput.value.trim() !== nameInput.dataset.orig ? nameInput.value.trim() : null,
          };
          const nothing = !Object.keys(edit).length && cover === 'keep' && !req.fillFromNames && !req.renameFromTags && !req.newFileName;
          if (nothing) return true;
          try {
            const r = await api.writeTags(req);
            if (r.errors?.length) {
              toast(`${r.errors.length} file(s) couldn't be saved — ${r.errors[0]}`, { type: 'error' });
            } else {
              toast(single ? 'Tags saved' : `Updated ${plural(r.done, 'song')}${r.renamed ? `, renamed ${r.renamed}` : ''}`, { type: 'success' });
            }
            return true;
          } catch (e) {
            toastError(e, "Couldn't save");
            return false;
          }
        },
      },
    ],
  });
}
