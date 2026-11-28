// Merge a band into another (fixes typos like "KORPIIKLAANI" vs "KORPIKLAANI" without renaming files).
import { api } from '../api.js';
import { store } from '../store.js';
import { h, bandArt } from '../dom.js';
import { openModal } from '../components/modal.js';
import { toast, toastError } from '../components/toast.js';
import { levenshtein, norm, plural } from '../util.js';
import { go } from '../router.js';

export async function mergeBands(from, into) {
  try {
    await api.mergeBand(from.key, into.name);
    toast(`${from.name} is now shown as ${into.name}`, { type: 'success' });
    return true;
  } catch (e) {
    toastError(e);
    return false;
  }
}

export function openMergeBand(band) {
  let target = null;
  const others = store.bands.filter((b) => !b.unknown && b.key !== band.key);
  // Most similar names first.
  others.sort((a, b) => levenshtein(a.key, band.key) - levenshtein(b.key, band.key) || b.count - a.count);
  const filter = h('input', { class: 'input', placeholder: 'Search bands…', autofocus: true });
  const list = h('div', { class: 'pick-list' });
  const draw = () => {
    const q = norm(filter.value);
    list.replaceChildren(
      ...others
        .filter((b) => !q || norm(b.name).includes(q))
        .slice(0, 80)
        .map((b) => {
          const art = bandArt(b, 'cover');
          const el = h('div', { class: `pick-item ${target === b ? 'on' : ''}` }, art,
            h('div', { class: 'grow ellipsis' }, b.name), h('span', { class: 'faint' }, plural(b.count, 'song')));
          el.addEventListener('click', () => {
            target = b;
            draw();
          });
          el.addEventListener('dblclick', () => {
            target = b;
            m.actions[1].el.click();
          });
          return el;
        }),
    );
  };
  filter.addEventListener('input', draw);
  draw();
  const m = openModal({
    title: `Merge “${band.name}” into…`,
    sub: 'Its songs will appear under the band you pick. Files are not renamed — you can undo this in Settings.',
    body: h('div', { class: 'field' }, filter, list),
    actions: [
      { label: 'Cancel' },
      {
        label: 'Merge',
        primary: true,
        icon: 'merge',
        onClick: async () => {
          if (!target) return false;
          const ok = await mergeBands(band, target);
          if (ok) go('band', target.key, { replace: true });
          return ok;
        },
      },
    ],
  });
}
