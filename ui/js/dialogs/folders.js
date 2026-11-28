// "Pick a folder" dialog listing the library's folders and folder playlists.
import { api } from '../api.js';
import { h } from '../dom.js';
import { icon } from '../icons.js';
import { openModal } from '../components/modal.js';
import { toastError } from '../components/toast.js';
import { norm } from '../util.js';

/** Loads folder choices for downloads/moves. */
export async function folderOptions() {
  try {
    return await api.folderOptions();
  } catch (e) {
    toastError(e);
    return [];
  }
}

/** A searchable list of folders. Returns { el, get value(), set value(path) }. */
export function folderPicker(options, initial) {
  let value = initial || options[0]?.path || '';
  const filter = h('input', { class: 'input', placeholder: 'Filter folders…' });
  const list = h('div', { class: 'pick-list' });
  const draw = () => {
    const q = norm(filter.value);
    list.replaceChildren(
      ...options
        .filter((o) => !q || norm(o.label).includes(q) || norm(o.path).includes(q))
        .map((o) => {
          const el = h('div', { class: `pick-item ${o.path === value ? 'on' : ''}`, title: o.path },
            icon(o.kind === 'playlist' ? 'folder' : o.kind === 'library' ? 'music' : 'folder'),
            h('div', { class: 'grow' }, h('div', { class: 'ellipsis' }, o.label), h('div', { class: 'faint ellipsis', style: { fontSize: '11.5px' } }, o.path)),
            o.kind === 'playlist' ? h('span', { class: 'pill accent' }, 'PLAYLIST') : null,
            h('span', { class: 'faint', style: { fontSize: '12px', whiteSpace: 'nowrap' } }, o.songs ? `${o.songs} songs` : ''));
          el.querySelector('svg').style.cssText = 'width:17px;height:17px;color:#fbbf24;flex-shrink:0';
          el.addEventListener('click', () => {
            value = o.path;
            draw();
            picker.onChange?.(value);
          });
          return el;
        }),
    );
    if (!list.children.length) list.append(h('div', { class: 'faint', style: { padding: '14px' } }, 'No matching folders'));
  };
  filter.addEventListener('input', draw);
  draw();
  const browse = h('button', { class: 'btn small', type: 'button' }, icon('folderOpen'), 'Browse…');
  browse.addEventListener('click', async () => {
    const path = await api.pickFolder('Choose a folder', value).catch(toastError);
    if (!path) return;
    if (!options.some((o) => o.path === path)) options.unshift({ path, label: path.split(/[\\/]/).pop() || path, songs: 0, kind: 'folder' });
    value = path;
    filter.value = '';
    draw();
    picker.onChange?.(value);
  });
  const el = h('div', { class: 'field' }, h('div', { style: { display: 'flex', gap: '8px' } }, filter, browse), list);
  const picker = {
    el,
    onChange: null,
    get value() {
      return value;
    },
  };
  return picker;
}

export async function pickFolderDialog({ title, confirm = 'Choose' }) {
  const options = await folderOptions();
  return new Promise((resolve) => {
    const picker = folderPicker(options);
    openModal({
      title,
      body: picker.el,
      actions: [
        { label: 'Cancel', value: null },
        { label: confirm, primary: true, onClick: () => picker.value || false },
      ],
      onClose: (v) => resolve(typeof v === 'string' ? v : null),
    });
  });
}
