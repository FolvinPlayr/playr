// Dialogs.
import { h } from '../dom.js';
import { icon } from '../icons.js';

/**
 * openModal({ title, sub, body, actions: [{ label, primary, danger, onClick, keep }], wide, onClose })
 * onClick may return false (or a Promise resolving to false) to keep the dialog open.
 */
export function openModal({ title, sub, body, actions = [], wide = false, onClose, left }) {
  const prevFocus = document.activeElement;
  const close = (result) => {
    backdrop.remove();
    document.removeEventListener('keydown', onKey, true);
    onClose?.(result);
    prevFocus?.focus?.();
  };
  const buttons = actions.map((a) => {
    const b = h('button', { class: `btn ${a.primary ? 'primary' : a.danger ? 'danger' : 'ghost'}`, disabled: a.disabled }, a.icon ? icon(a.icon) : null, a.label);
    b.addEventListener('click', async () => {
      if (!a.onClick) return close(a.value);
      b.disabled = true;
      try {
        const r = await a.onClick();
        if (r !== false) close(a.value ?? r);
      } finally {
        b.disabled = false;
      }
    });
    a.el = b;
    return b;
  });
  const modal = h(
    'div',
    { class: `modal ${wide ? 'wide' : ''}`, role: 'dialog', 'aria-modal': 'true', 'aria-label': title },
    h(
      'div',
      { class: 'modal-head' },
      h('div', { class: 'grow' }, h('h2', null, title), sub ? h('div', { class: 'sub' }, sub) : null),
      h('button', { class: 'icon-btn', 'aria-label': 'Close', onClick: () => close() }, icon('x')),
    ),
    h('div', { class: 'modal-body' }, body),
    actions.length || left ? h('div', { class: 'modal-foot' }, left ? h('div', { class: 'left' }, left) : null, buttons) : null,
  );
  const backdrop = h('div', { class: 'modal-backdrop' }, modal);
  backdrop.addEventListener('mousedown', (e) => {
    if (e.target === backdrop) backdrop.dataset.down = '1';
  });
  backdrop.addEventListener('mouseup', (e) => {
    if (e.target === backdrop && backdrop.dataset.down) close();
    delete backdrop.dataset.down;
  });
  const onKey = (e) => {
    if (e.key === 'Escape') {
      e.stopPropagation();
      close();
    } else if (e.key === 'Enter' && !e.shiftKey && e.target.tagName !== 'TEXTAREA' && e.target.tagName !== 'BUTTON' && !e.target.closest('[data-enter-local]')) {
      const primary = actions.find((a) => a.primary && !a.el.disabled);
      if (primary) {
        e.preventDefault();
        primary.el.click();
      }
    }
  };
  document.addEventListener('keydown', onKey, true);
  document.getElementById('modalRoot').append(backdrop);
  setTimeout(() => (modal.querySelector('[autofocus]') || modal.querySelector('input, select, textarea') || buttons.at(-1))?.focus(), 30);
  return { close, modal, actions };
}

export function confirmDialog({ title, message, confirm = 'OK', danger = false, icon: ic }) {
  return new Promise((resolve) => {
    openModal({
      title,
      body: h('p', { style: { margin: 0, color: 'var(--text-2)' } }, message),
      actions: [
        { label: 'Cancel', value: false },
        { label: confirm, primary: !danger, danger, icon: ic, value: true },
      ],
      onClose: (v) => resolve(!!v),
    });
  });
}

export function promptDialog({ title, label, value = '', confirm = 'Save', hint, suffix }) {
  return new Promise((resolve) => {
    const input = h('input', { class: 'input', value, autofocus: true });
    const field = h('div', { class: 'field' }, label ? h('label', null, label) : null,
      suffix ? h('div', { style: { display: 'flex', gap: '8px', alignItems: 'center' } }, input, h('span', { class: 'faint' }, suffix)) : input,
      hint ? h('div', { class: 'field-hint' }, hint) : null);
    setTimeout(() => { input.focus(); input.select(); }, 40);
    openModal({
      title,
      body: field,
      actions: [
        { label: 'Cancel', value: null },
        { label: confirm, primary: true, onClick: () => input.value.trim() || false },
      ],
      onClose: (v) => resolve(typeof v === 'string' ? v : null),
    });
  });
}
