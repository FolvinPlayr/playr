// Convert MP4/WEBM/M4A/... to MP3.
import { api } from '../api.js';
import { store, emit } from '../store.js';
import { h, check } from '../dom.js';
import { icon } from '../icons.js';
import { openModal } from '../components/modal.js';
import { toast, toastError } from '../components/toast.js';
import { plural, fmtSize } from '../util.js';
import { trashName } from '../actions.js';

const QUALITIES = [
  ['v0', 'Best (VBR ~245 kbps) — recommended'],
  ['320', '320 kbps'],
  ['256', '256 kbps'],
  ['192', '192 kbps — smaller files'],
  ['128', '128 kbps — smallest'],
];

export function openConvert(ids) {
  const tracks = ids.map((id) => store.byId.get(id)).filter((t) => t && t.ext !== 'mp3');
  if (!tracks.length) {
    toast('Those songs are already MP3.');
    return;
  }
  const quality = h('select', { class: 'select' }, QUALITIES.map(([v, label]) => h('option', { value: v }, label)));
  quality.value = store.settings.mp3Quality || 'v0';
  let deleteOriginal = store.settings.deleteOriginalAfterConvert ?? true;
  const del = check(`Move the originals to the ${trashName()} afterwards`, deleteOriginal, (v) => (deleteOriginal = v),
    'Recommended, so the same song doesn\'t show up twice. Play counts and ratings move over to the MP3.');
  const total = tracks.reduce((s, t) => s + (t.size || 0), 0);
  const formats = [...new Set(tracks.map((t) => t.ext.toUpperCase()))].join(', ');
  const body = h(
    'div',
    { style: { display: 'flex', flexDirection: 'column', gap: '16px' } },
    !store.hasFfmpeg
      ? h('div', { class: 'notice bad' }, icon('alert'), h('div', null, 'ffmpeg is needed for converting but wasn\'t found. See Settings → Tools.'))
      : null,
    h('div', { class: 'field' },
      h('label', null, `${plural(tracks.length, 'file')} · ${formats} · ${fmtSize(total)}`),
      h('div', { class: 'file-list' }, tracks.slice(0, 40).map((t) => h('div', null, t.fileName)), tracks.length > 40 ? h('div', null, `…and ${tracks.length - 40} more`) : null)),
    h('div', { class: 'field' }, h('label', null, 'MP3 quality'), quality),
    del,
    h('div', { class: 'notice' }, icon('info'), h('div', null, 'Tags and cover art are copied over. Converting runs in the background — you can keep listening.')),
  );
  openModal({
    title: tracks.length === 1 ? 'Convert to MP3' : `Convert ${tracks.length} songs to MP3`,
    body,
    actions: [
      { label: 'Cancel' },
      {
        label: 'Convert',
        primary: true,
        icon: 'convert',
        disabled: !store.hasFfmpeg,
        onClick: async () => {
          try {
            await api.convert(tracks.map((t) => t.id), quality.value, deleteOriginal);
            api.updateSettings({ mp3Quality: quality.value, deleteOriginalAfterConvert: deleteOriginal }).catch(() => {});
            toast('Converting in the background…', { action: { label: 'Show progress', onClick: () => emit('open-jobs') } });
            return true;
          } catch (e) {
            toastError(e);
            return false;
          }
        },
      },
    ],
  });
}
