// Waveform seek bar: the song's loudness outline, played part in colour, the rest light grey.
import { h } from '../dom.js';
import { clamp } from '../util.js';

const BAR = 2;
const GAP = 1;

/**
 * waveform({ onSeek(fraction), format(fraction) → tooltip text, onKey(e) })
 * → { el, setProgress(0..1), setPeaks(Uint8Array | null), redraw() }
 */
export function waveform({ onSeek, format, onKey } = {}) {
  const canvas = document.createElement('canvas');
  const tip = h('div', { class: 'tip' });
  const el = h('div', { class: 'wave', role: 'slider', tabindex: '0', 'aria-label': 'Seek' }, canvas, tip);
  let peaks = null;
  let progress = 0;
  let hover = -1;
  let dragging = false;
  let colors = null;

  const readColors = () => {
    const css = getComputedStyle(document.documentElement);
    const rgb = css.getPropertyValue('--accent-rgb').trim() || '139, 92, 246';
    colors = {
      played: css.getPropertyValue('--chart').trim() || `rgb(${rgb})`,
      preview: `rgba(${rgb}, 0.5)`,
      rest: 'rgba(222, 226, 234, 0.78)',
      empty: 'rgba(222, 226, 234, 0.25)',
    };
  };

  function level(from, to) {
    if (!peaks || !peaks.length) return 0.32;
    const a = Math.floor(from * peaks.length);
    const b = Math.max(a + 1, Math.floor(to * peaks.length));
    let m = 0;
    for (let i = a; i < b && i < peaks.length; i++) m = Math.max(m, peaks[i]);
    return m / 255;
  }

  function draw() {
    const w = el.clientWidth;
    const ht = el.clientHeight;
    if (!w || !ht) return;
    if (!colors) readColors();
    const dpr = window.devicePixelRatio || 1;
    if (canvas.width !== Math.round(w * dpr) || canvas.height !== Math.round(ht * dpr)) {
      canvas.width = Math.round(w * dpr);
      canvas.height = Math.round(ht * dpr);
    }
    const ctx = canvas.getContext('2d');
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, ht);
    const n = Math.max(1, Math.floor((w + GAP) / (BAR + GAP)));
    for (let i = 0; i < n; i++) {
      const f0 = i / n;
      const f1 = (i + 1) / n;
      const v = Math.max(0.07, level(f0, f1));
      const bh = Math.max(2, v * (ht - 2));
      const y = (ht - bh) / 2;
      const mid = (f0 + f1) / 2;
      ctx.fillStyle = mid <= progress ? colors.played : hover >= 0 && mid <= hover ? colors.preview : peaks ? colors.rest : colors.empty;
      ctx.fillRect(i * (BAR + GAP), y, BAR, bh);
    }
  }

  const at = (clientX) => {
    const r = el.getBoundingClientRect();
    return clamp((clientX - r.left) / r.width, 0, 1);
  };
  el.addEventListener('pointermove', (e) => {
    const f = at(e.clientX);
    hover = f;
    if (format) {
      tip.textContent = format(f);
      tip.style.left = `${f * 100}%`;
    }
    if (dragging) progress = f;
    draw();
  });
  el.addEventListener('pointerleave', () => {
    hover = -1;
    draw();
  });
  el.addEventListener('pointerdown', (e) => {
    if (e.button !== 0) return;
    dragging = true;
    el.setPointerCapture(e.pointerId);
    progress = at(e.clientX);
    draw();
  });
  const end = (e) => {
    if (!dragging) return;
    dragging = false;
    onSeek?.(at(e.clientX));
  };
  el.addEventListener('pointerup', end);
  el.addEventListener('pointercancel', () => (dragging = false));
  el.addEventListener('keydown', (e) => onKey?.(e));
  new ResizeObserver(() => draw()).observe(el);

  return {
    el,
    setProgress(p) {
      if (dragging) return;
      const next = Number.isFinite(p) ? clamp(p, 0, 1) : 0;
      if (Math.abs(next - progress) < 0.0005) return;
      progress = next;
      draw();
    },
    setPeaks(p) {
      peaks = p;
      draw();
    },
    redraw() {
      colors = null;
      draw();
    },
    get dragging() {
      return dragging;
    },
  };
}
