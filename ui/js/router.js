// Minimal view router with back-navigation.
import { clear } from './dom.js';
import { emit } from './store.js';

const views = {};
const history = [];
let current = null;
let instance = null;

export function registerView(name, render) {
  views[name] = render;
}

export function go(name, param = null, { replace = false } = {}) {
  if (current && current.name === name && current.param === param) return;
  if (current && !replace) {
    current.scroll = document.querySelector('#main .tl-scroll, #main .view-scroll')?.scrollTop || 0;
    history.push(current);
    if (history.length > 50) history.shift();
  }
  current = { name, param };
  render();
}

export function back() {
  if (!history.length) return;
  current = history.pop();
  render(current.scroll);
}

export const canGoBack = () => history.length > 0;
export const route = () => current;

function render(scroll) {
  instance?.destroy?.();
  const main = document.getElementById('main');
  clear(main);
  const fn = views[current.name] || views.songs;
  instance = fn(main, current.param) || {};
  if (scroll) {
    requestAnimationFrame(() => {
      const el = main.querySelector('.tl-scroll, .view-scroll');
      if (el) el.scrollTop = scroll;
    });
  }
  emit('route', current);
}

/** Re-renders the visible view with fresh data (keeps scroll/selection when the view supports it). */
export function refreshView() {
  if (!current) return;
  if (instance?.update) instance.update();
  else render();
}
