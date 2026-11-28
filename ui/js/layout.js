// Resizable layout: drag handles for panels and list columns, interface zoom, corner style.
import { clamp, storageGet, storageSet } from './util.js';

const root = document.documentElement;
const KEY = 'playr.layout';

function persist(name, value) {
  const saved = storageGet(KEY, {});
  saved[name] = value;
  storageSet(KEY, saved);
}

export function setSize(name, px, save = true) {
  const v = `${Math.round(px)}px`;
  root.style.setProperty(name, v);
  if (save) persist(name, v);
}

export function getSize(name, fallback) {
  const v = parseFloat(getComputedStyle(root).getPropertyValue(name));
  return Number.isFinite(v) ? v : fallback;
}

/** Generic horizontal drag helper. onMove(dx) is called with the distance from the start. */
export function dragX(e, onMove, onEnd) {
  e.preventDefault();
  const startX = e.clientX;
  document.body.classList.add('resizing');
  const move = (ev) => onMove(ev.clientX - startX);
  const up = () => {
    window.removeEventListener('pointermove', move);
    window.removeEventListener('pointerup', up);
    document.body.classList.remove('resizing');
    onEnd?.();
    window.dispatchEvent(new Event('resize'));
  };
  window.addEventListener('pointermove', move);
  window.addEventListener('pointerup', up);
}

function addSplitter(panel, name, dir, min, maxFn, def) {
  const sp = document.createElement('div');
  sp.className = 'splitter';
  sp.title = 'Drag to resize · double-click to reset';
  panel.append(sp);
  sp.addEventListener('pointerdown', (e) => {
    const startW = panel.getBoundingClientRect().width;
    sp.classList.add('dragging');
    dragX(e, (dx) => setSize(name, clamp(startW + dx * dir, min, maxFn()), false), () => {
      sp.classList.remove('dragging');
      persist(name, root.style.getPropertyValue(name));
    });
  });
  sp.addEventListener('dblclick', () => setSize(name, def));
}

/** Drag handle on the left edge of a list column header (the title column absorbs the rest). */
export function columnGrip(name, min = 16) {
  const grip = document.createElement('span');
  grip.className = 'col-grip';
  grip.title = 'Drag to resize column';
  grip.addEventListener('click', (e) => e.stopPropagation());
  grip.addEventListener('pointerdown', (e) => {
    e.stopPropagation();
    const start = getSize(name, 80);
    dragX(e, (dx) => setSize(name, clamp(start - dx, min, window.innerWidth * 0.8), false), () => persist(name, root.style.getPropertyValue(name)));
  });
  grip.addEventListener('dblclick', (e) => {
    e.stopPropagation();
    root.style.removeProperty(name);
    const saved = storageGet(KEY, {});
    delete saved[name];
    storageSet(KEY, saved);
  });
  return grip;
}

/**
 * A handle that changes a block's height by dragging (top bar, player bar, sidebar split).
 * dir = 1: dragging down makes it taller; dir = -1: dragging up makes it taller.
 */
export function rowSplitter(name, dir, min, maxFn, def, title = 'Drag to resize · double-click to reset') {
  const sp = document.createElement('div');
  sp.className = 'splitter-row';
  sp.title = title;
  sp.addEventListener('pointerdown', (e) => {
    e.preventDefault();
    e.stopPropagation();
    const start = getSize(name, def);
    const startY = e.clientY;
    sp.classList.add('dragging');
    document.body.classList.add('resizing-row');
    const move = (ev) => setSize(name, clamp(start + (ev.clientY - startY) * dir, min, maxFn()), false);
    const up = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      sp.classList.remove('dragging');
      document.body.classList.remove('resizing-row');
      persist(name, root.style.getPropertyValue(name));
      window.dispatchEvent(new Event('resize'));
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
  });
  sp.addEventListener('dblclick', () => setSize(name, def));
  return sp;
}

// ---------------------------------------------------------------------------------------------
// Interface zoom

let zoom = 1;
export function applyZoom(z) {
  zoom = clamp(Math.round(z * 100) / 100, 0.6, 2);
  try {
    window.__TAURI__.webview.getCurrentWebview().setZoom(zoom);
  } catch {
    root.style.zoom = String(zoom);
  }
  return zoom;
}
export const currentZoom = () => zoom;

export function applyShape(shape) {
  root.dataset.shape = shape || 'rounded';
}

export function initLayout() {
  for (const [k, v] of Object.entries(storageGet(KEY, {}))) root.style.setProperty(k, v);
  addSplitter(document.getElementById('sidebar'), '--sidebar-w', 1, 44, () => window.innerWidth - 200, 248);
  addSplitter(document.getElementById('queuePanel'), '--queue-w', -1, 120, () => window.innerWidth - 200, 340);
  document.querySelector('.topbar').append(rowSplitter('--topbar-h', 1, 32, () => window.innerHeight * 0.6, 60, 'Drag to change the top bar height · double-click to reset'));
  document.getElementById('playerbar').append(rowSplitter('--player-h', -1, 48, () => window.innerHeight * 0.85, 88, 'Drag to change the player height · double-click to reset'));
}
