// Small notifications above the player bar.
import { h } from '../dom.js';
import { icon } from '../icons.js';

const ICON = { success: 'checkCircle', error: 'alert', info: 'info' };

export function toast(message, { type = 'info', action, timeout } = {}) {
  const root = document.getElementById('toastRoot');
  const el = h('div', { class: `toast ${type}`, role: 'status' }, icon(ICON[type] || 'info'), h('span', { class: 'grow' }, message));
  const dismiss = () => {
    el.classList.add('out');
    setTimeout(() => el.remove(), 200);
  };
  if (action) {
    el.append(h('button', { class: 'btn small', onClick: () => { dismiss(); action.onClick(); } }, action.label));
  }
  el.addEventListener('click', (e) => { if (!e.target.closest('button')) dismiss(); });
  root.append(el);
  while (root.children.length > 4) root.firstChild.remove();
  setTimeout(dismiss, timeout ?? (type === 'error' ? 7000 : action ? 6000 : 3200));
  return dismiss;
}

export const toastError = (e, prefix) => toast(`${prefix ? prefix + ': ' : ''}${String(e?.message || e)}`, { type: 'error' });
