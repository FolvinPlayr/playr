// Tiny DOM builder: h('div', { class: 'x', onClick }, child, 'text', [more]).
import { icon } from './icons.js';
import { gradientFor } from './util.js';
import { thumbOf } from './api.js';

export function h(tag, props, ...children) {
  const el = document.createElement(tag);
  if (props) {
    for (const [k, v] of Object.entries(props)) {
      if (v == null || v === false) continue;
      if (k === 'class') el.className = v;
      else if (k === 'style' && typeof v === 'object') Object.assign(el.style, v);
      else if (k === 'dataset') Object.assign(el.dataset, v);
      else if (k.startsWith('on') && typeof v === 'function') el.addEventListener(k.slice(2).toLowerCase(), v);
      else if (k === 'value') el.value = v;
      else if (k === 'checked') el.checked = !!v;
      else if (v === true) el.setAttribute(k, '');
      else el.setAttribute(k, v);
    }
  }
  append(el, children);
  return el;
}

function append(el, children) {
  for (const c of children) {
    if (c == null || c === false) continue;
    if (Array.isArray(c)) append(el, c);
    else el.append(c instanceof Node ? c : document.createTextNode(String(c)));
  }
}

export const $ = (sel, root = document) => root.querySelector(sel);

export function clear(el) {
  while (el.firstChild) el.firstChild.remove();
  return el;
}

/** Icon button with a tooltip. */
export function iconBtn(name, title, onClick, cls = '') {
  return h('button', { class: `icon-btn ${cls}`, title, 'aria-label': title, onClick }, icon(name));
}

export function btn(label, { icon: ic, cls = '', onClick, title, disabled } = {}) {
  return h('button', { class: `btn ${cls}`, onClick, title, disabled }, ic ? icon(ic) : null, label);
}

/** Square artwork for a song: thumbnail, or a coloured tile with a note. */
export function coverEl(track, cls = 'cover', { full = false, src } = {}) {
  const el = h('div', { class: cls });
  el.style.background = gradientFor(track?.bandKey || track?.band || track?.title || '');
  el.append(icon('music'));
  const url = src !== undefined ? src : full ? null : thumbOf(track);
  if (url) {
    const img = new Image();
    img.decoding = 'async';
    img.alt = '';
    img.draggable = false;
    img.onerror = () => img.remove();
    img.src = url;
    el.append(img);
  }
  return el;
}

/** Band artwork: up to four covers in a grid, or the band's initials. */
export function bandArt(band, cls = 'band-art') {
  const el = h('div', { class: cls });
  el.style.background = gradientFor(band.key || band.name);
  const covers = band.covers || [];
  if (covers.length) {
    const grid = h('div', { class: `mosaic ${covers.length < 4 ? 'one' : ''}` });
    const use = covers.length < 4 ? covers.slice(0, 1) : covers.slice(0, 4);
    for (const t of use) {
      const img = new Image();
      img.decoding = 'async';
      img.alt = '';
      img.draggable = false;
      img.src = thumbOf(t);
      img.onerror = () => { img.style.visibility = 'hidden'; };
      grid.append(img);
    }
    el.append(grid);
  } else {
    // No band-specific artwork: set the band's name like a gig poster.
    const name = band.unknown ? '♪' : band.name || '?';
    const len = name.length;
    const longest = Math.max(1, ...name.split(/\s+/).map((w) => w.length));
    // Sizes are relative to the tile width, and the longest word always fits on one line.
    const byLength = len <= 4 ? 21 : len <= 8 ? 16 : len <= 14 ? 13 : len <= 22 ? 10.5 : 9;
    const word = h('div', { class: 'band-word' }, name);
    word.style.setProperty('--fs', `${Math.min(byLength, 88 / longest).toFixed(2)}cqi`);
    el.append(word);
  }
  return el;
}

export function check(label, checked, onChange, hint) {
  const input = h('input', { type: 'checkbox', checked });
  input.addEventListener('change', () => onChange?.(input.checked));
  const el = h(
    'label',
    { class: 'check' },
    input,
    h('span', { class: 'box' }, icon('check')),
    h('span', { class: 'check-text' }, h('span', null, label), hint ? h('small', null, hint) : null),
  );
  el.input = input;
  return el;
}

export function toggle(checked, onChange) {
  const input = h('input', { type: 'checkbox', checked });
  input.addEventListener('change', () => onChange?.(input.checked));
  const el = h('label', { class: 'switch' }, input, h('span', { class: 'track' }));
  el.input = input;
  return el;
}
