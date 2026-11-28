// Seek / volume slider with drag support.
import { h } from '../dom.js';

/**
 * slider({ onChange(v, final), format(v) }) → { el, set(value 0..1, buffered 0..1) }
 */
export function slider({ onInput, onCommit, format, cls = '' } = {}) {
  const fill = h('div', { class: 'fill' });
  const buffered = h('div', { class: 'buffered' });
  const knob = h('div', { class: 'knob' });
  const tip = h('div', { class: 'tip' });
  const el = h('div', { class: `slider ${cls}`, role: 'slider', tabindex: '0' }, h('div', { class: 'rail' }, buffered, fill), knob, tip);
  let value = 0;
  let dragging = false;

  const at = (clientX) => {
    const r = el.getBoundingClientRect();
    return Math.min(1, Math.max(0, (clientX - r.left) / r.width));
  };
  const draw = (v) => {
    fill.style.width = `${v * 100}%`;
    knob.style.left = `${v * 100}%`;
  };
  el.addEventListener('pointerdown', (e) => {
    if (e.button !== 0) return;
    dragging = true;
    el.classList.add('dragging');
    el.setPointerCapture(e.pointerId);
    const v = at(e.clientX);
    draw(v);
    onInput?.(v);
  });
  el.addEventListener('pointermove', (e) => {
    const v = at(e.clientX);
    if (format) {
      tip.textContent = format(v);
      tip.style.left = `${v * 100}%`;
    }
    if (dragging) {
      draw(v);
      onInput?.(v);
    }
  });
  const end = (e) => {
    if (!dragging) return;
    dragging = false;
    el.classList.remove('dragging');
    const v = at(e.clientX);
    value = v;
    draw(v);
    onCommit?.(v);
  };
  el.addEventListener('pointerup', end);
  el.addEventListener('pointercancel', end);
  el.addEventListener('keydown', (e) => {
    const step = e.shiftKey ? 0.1 : 0.02;
    if (e.key === 'ArrowRight' || e.key === 'ArrowUp') value = Math.min(1, value + step);
    else if (e.key === 'ArrowLeft' || e.key === 'ArrowDown') value = Math.max(0, value - step);
    else return;
    e.preventDefault();
    e.stopPropagation();
    draw(value);
    onCommit?.(value);
  });
  if (!format) tip.remove();
  return {
    el,
    set(v, b) {
      if (dragging) return;
      value = Number.isFinite(v) ? v : 0;
      draw(value);
      if (b != null) buffered.style.width = `${b * 100}%`;
    },
    get dragging() {
      return dragging;
    },
  };
}
