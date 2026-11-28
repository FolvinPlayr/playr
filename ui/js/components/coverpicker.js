// Finds artwork online (YouTube Music, Deezer, Apple Music) and lets you pick one.
import { api } from '../api.js';
import { h } from '../dom.js';
import { icon } from '../icons.js';
import { toastError } from './toast.js';

/**
 * coverPicker({ artist, title, onPick(localPath, previewUrl), onClose })
 * → element with a search box and a grid of suggestions.
 */
export function coverPicker({ artist = '', title = '', onPick, onClose }) {
  const input = h('input', { class: 'input', value: `${artist} ${title}`.trim(), placeholder: 'Artist and song or album…', spellcheck: 'false', 'data-enter-local': '1' });
  const grid = h('div', { class: 'cover-grid' });
  const status = h('div', { class: 'faint', style: { fontSize: '12px', margin: '2px 0 8px' } });
  let token = 0;

  async function search(useFields) {
    const my = ++token;
    grid.replaceChildren();
    status.replaceChildren(h('span', { style: { display: 'inline-flex', gap: '8px', alignItems: 'center' } }, h('span', { class: 'spinner' }), 'Looking for pictures…'));
    try {
      const q = input.value.trim();
      const list = useFields ? await api.coverSuggestions(artist, title) : await api.coverSuggestions(q, '');
      if (my !== token) return;
      status.textContent = list.length ? 'Click a picture to use it.' : 'Nothing found — try different words.';
      grid.replaceChildren(
        ...list.map((s) => {
          const img = h('img', { src: s.thumb, alt: '', loading: 'lazy' });
          const opt = h('div', { class: 'cover-opt', title: `${s.label}\n${s.source}` }, img, h('span', { class: 'src' }, s.source), h('div', { class: 'cap' }, s.label));
          img.onerror = () => opt.remove();
          opt.addEventListener('click', async () => {
            opt.style.opacity = '.5';
            try {
              const path = await api.fetchCover(s.url);
              onPick(path, s.thumb);
            } catch (e) {
              toastError(e, "Couldn't use that picture");
              opt.style.opacity = '';
            }
          });
          return opt;
        }),
      );
    } catch (e) {
      if (my === token) status.textContent = `Search failed: ${e}`;
    }
  }

  input.addEventListener('keydown', (e) => {
    if (e.key === 'Enter') {
      e.preventDefault();
      e.stopPropagation();
      search(false);
    }
  });
  const el = h('div', null,
    h('div', { class: 'cover-pop-head' }, input,
      h('button', { class: 'btn small', type: 'button', onClick: () => search(false) }, icon('search'), 'Search'),
      onClose ? h('button', { class: 'icon-btn small', type: 'button', title: 'Close', onClick: onClose }, icon('x')) : null),
    status, grid);
  search(!!(artist || title));
  setTimeout(() => input.focus(), 30);
  return el;
}
