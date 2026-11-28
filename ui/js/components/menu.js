// Right-click menus with submenus.
import { h, clear } from '../dom.js';
import { icon } from '../icons.js';

const root = () => document.getElementById('menuRoot');
let openMenus = [];

export function closeMenus() {
  openMenus.forEach((m) => m.remove());
  openMenus = [];
}

function place(menu, x, y, parentRect) {
  document.getElementById('menuRoot').append(menu);
  // offset* sizes ignore the opening animation's scale transform.
  const r = { width: menu.offsetWidth, height: menu.offsetHeight };
  const vw = window.innerWidth;
  const vh = window.innerHeight;
  let left = x;
  let top = y;
  if (parentRect) {
    left = parentRect.right + 2;
    top = parentRect.top - 6;
    if (left + r.width > vw - 8) left = parentRect.left - r.width - 2;
  }
  if (left + r.width > vw - 8) left = vw - r.width - 8;
  if (top + r.height > vh - 8) top = Math.max(8, vh - r.height - 8);
  menu.style.left = `${Math.max(8, left)}px`;
  menu.style.top = `${Math.max(8, top)}px`;
}

/**
 * items: [{ label, icon, onClick, hint, danger, disabled, submenu: [...] , render: () => Element }, '-' for separators]
 */
function buildMenu(items, depth, header) {
  const menu = h('div', { class: 'menu', role: 'menu' });
  if (header) menu.append(h('div', { class: 'menu-head' }, header));
  for (const item of items) {
    if (!item) continue;
    if (item === '-') {
      if (menu.lastChild && !menu.lastChild.classList.contains('menu-sep') && !menu.lastChild.classList.contains('menu-head')) {
        menu.append(h('div', { class: 'menu-sep' }));
      }
      continue;
    }
    if (item.render) {
      menu.append(item.render());
      continue;
    }
    const el = h(
      'button',
      { class: `menu-item ${item.danger ? 'danger' : ''}`, role: 'menuitem', disabled: item.disabled, title: item.title },
      item.icon ? icon(item.icon) : h('span', { style: { width: '16px' } }),
      h('span', { class: 'grow ellipsis' }, item.label),
      item.hint ? h('span', { class: 'hint' }, item.hint) : null,
      item.submenu ? icon('chevronRight', 'chev') : null,
    );
    if (item.submenu) {
      let timer;
      const open = () => {
        clearTimeout(timer);
        openMenus.slice(depth + 1).forEach((m) => m.remove());
        openMenus = openMenus.slice(0, depth + 1);
        menu.querySelectorAll('.menu-item.open').forEach((x) => x.classList.remove('open'));
        el.classList.add('open');
        const sub = buildMenu(typeof item.submenu === 'function' ? item.submenu() : item.submenu, depth + 1);
        openMenus.push(sub);
        place(sub, 0, 0, el.getBoundingClientRect());
      };
      el.addEventListener('mouseenter', () => { timer = setTimeout(open, 120); });
      el.addEventListener('mouseleave', () => clearTimeout(timer));
      el.addEventListener('click', (e) => { e.stopPropagation(); open(); });
    } else {
      el.addEventListener('mouseenter', () => {
        openMenus.slice(depth + 1).forEach((m) => m.remove());
        openMenus = openMenus.slice(0, depth + 1);
        menu.querySelectorAll('.menu-item.open').forEach((x) => x.classList.remove('open'));
      });
      el.addEventListener('click', (e) => {
        e.stopPropagation();
        closeMenus();
        item.onClick?.();
      });
    }
    menu.append(el);
  }
  if (menu.lastChild?.classList.contains('menu-sep')) menu.lastChild.remove();
  return menu;
}

export function openMenu(items, x, y, header) {
  closeMenus();
  clear(root());
  const menu = buildMenu(items, 0, header);
  openMenus.push(menu);
  place(menu, x, y);
  return menu;
}

/** Opens a menu below a button. */
export function openMenuAt(el, items, header) {
  const r = el.getBoundingClientRect();
  return openMenu(items, r.left, r.bottom + 6, header);
}

document.addEventListener('mousedown', (e) => {
  if (openMenus.length && !e.target.closest('.menu')) closeMenus();
});
document.addEventListener('keydown', (e) => {
  if (e.key === 'Escape' && openMenus.length) {
    closeMenus();
    e.stopPropagation();
  }
}, true);
window.addEventListener('blur', closeMenus);
window.addEventListener('resize', closeMenus);
document.addEventListener('wheel', (e) => {
  if (!e.target.closest('.menu')) closeMenus();
}, { passive: true });
