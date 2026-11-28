// Left navigation: library views, folder playlists, settings, scan status.
import { store, on } from './store.js';
import { h } from './dom.js';
import { icon } from './icons.js';
import { fmtNum } from './util.js';
import { go, route } from './router.js';
import { openMenu, openMenuAt } from './components/menu.js';
import { addPlaylistFlow, addSubfolderPlaylistsFlow, playlistMenu, shufflePlaylist } from './actions.js';

let scanProgress = null;

function navItem(iconName, label, target, param, count, extraCls = '') {
  const r = route();
  const active = r && r.name === target && (param == null || r.param === param);
  const el = h('button', { class: `nav-item ${active ? 'active' : ''} ${extraCls}`, title: label },
    icon(iconName), h('span', { class: 'nav-text' }, label), count != null ? h('span', { class: 'count' }, fmtNum(count)) : null);
  el.addEventListener('click', () => go(target, param));
  return el;
}

function render() {
  const el = document.getElementById('sidebar');
  // Re-draw the content but keep the width handle that lives on the sidebar's edge.
  [...el.children].forEach((c) => {
    if (!c.classList.contains('splitter')) c.remove();
  });
  const bandCount = store.bands.filter((b) => !b.unknown).length;
  const addBtn = h('button', { class: 'icon-btn', title: 'Add folder playlist', 'aria-label': 'Add folder playlist' }, icon('plus'));
  addBtn.addEventListener('click', () =>
    openMenuAt(addBtn, [
      { label: 'Turn a folder into a playlist…', icon: 'folderPlus', onClick: addPlaylistFlow },
      { label: 'Make every sub-folder a playlist…', icon: 'folder', onClick: addSubfolderPlaylistsFlow },
    ]));

  const playlists = store.playlists.map((p) => {
    const item = navItem('folder', p.name, 'playlist', p.id, p.trackIds.length, `playlist ${p.exists ? '' : 'missing'}`);
    item.title = `${p.name}\n${p.folders.map((f) => (f.exists ? '' : '⚠ missing: ') + f.path).join('\n')}\nUpdates automatically when files change`;
    item.addEventListener('contextmenu', (e) => {
      e.preventDefault();
      openMenu(playlistMenu(p), e.clientX, e.clientY, p.name);
    });
    item.addEventListener('dblclick', () => shufflePlaylist(p));
    return item;
  });

  const scanning = store.scanning
    ? h('div', { class: 'scan-status' }, h('div', { class: 'spinner' }),
        scanProgress ? `Reading songs… ${scanProgress.done}/${scanProgress.total}` : 'Checking your folders…')
    : null;

  el.append(
    h('div', { class: 'side-scroll' },
      h('div', { class: 'side-section' },
        h('div', { class: 'side-label' }, 'Library'),
        navItem('music', 'All songs', 'songs', null, store.tracks.length),
        navItem('bands', 'Bands', 'bands', null, bandCount),
        navItem('stats', 'Stats', 'stats')),
      h('div', { class: 'side-section' },
        h('div', { class: 'side-label' }, 'Folder playlists', addBtn),
        playlists.length
          ? playlists
          : h('div', { class: 'side-empty' }, 'Turn any folder into a playlist that updates itself.',
              h('button', { class: 'btn small', onClick: addPlaylistFlow }, icon('folderPlus'), 'Add folder')))),
    h('div', { class: 'side-foot' }, scanning, navItem('settings', 'Settings', 'settings')),
  );
}

export function initSidebar() {
  render();
  on('library', render);
  on('route', render);
  on('scan', render);
  on('scan-progress', (p) => {
    scanProgress = p.done >= p.total ? null : p;
    render();
  });
}
