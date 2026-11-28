// Optional music visualizer: a strip above the player bar (toggle with its button or V).
import { player } from './player.js';
import { on, emit } from './store.js';
import { h, iconBtn } from './dom.js';
import { storageGet, storageSet } from './util.js';
import { rowSplitter } from './layout.js';

const MODES = [
  ['bars', 'Bars'],
  ['mirror', 'Mirror'],
  ['wave', 'Wave'],
  ['circle', 'Circle'],
];

export function initVisualizer() {
  const root = document.getElementById('viz');
  const canvas = document.createElement('canvas');
  const prefs = storageGet('playr.viz', { open: false, mode: 'bars' });
  let frame = 0;
  let freq = null;
  let wave = null;
  let peaks = null; // smoothed bar heights

  const seg = h('div', { class: 'segmented' });
  const drawModes = () =>
    seg.replaceChildren(
      ...MODES.map(([id, label]) => {
        const b = h('button', { class: prefs.mode === id ? 'on' : '' }, label);
        b.addEventListener('click', () => {
          prefs.mode = id;
          storageSet('playr.viz', prefs);
          peaks = null;
          drawModes();
        });
        return b;
      }),
    );
  drawModes();
  root.append(
    rowSplitter('--viz-h', -1, 40, () => window.innerHeight * 0.8, 140, 'Drag to resize the visualizer · double-click to reset'),
    canvas,
    h('div', { class: 'viz-modes', style: { display: 'flex', gap: '6px', alignItems: 'center' } }, seg,
      iconBtn('x', 'Hide visualizer', () => setOpen(false), 'small')),
  );

  const colors = () => {
    const css = getComputedStyle(document.documentElement);
    return { a: css.getPropertyValue('--accent').trim() || '#8b5cf6', b: css.getPropertyValue('--accent-2').trim() || '#ec4899' };
  };

  /** Log-spaced bands so bass and treble both get room. */
  function bands(n, data, sampleRate) {
    const out = new Float32Array(n);
    const nyquist = sampleRate / 2;
    const lo = 30;
    const hi = Math.min(16000, nyquist);
    for (let i = 0; i < n; i++) {
      const f0 = lo * Math.pow(hi / lo, i / n);
      const f1 = lo * Math.pow(hi / lo, (i + 1) / n);
      const p0 = (f0 / nyquist) * data.length;
      const p1 = (f1 / nyquist) * data.length;
      let m = 0;
      if (p1 - p0 < 1) {
        // Narrower than one FFT bin (bass end): interpolate between neighbouring bins.
        const p = (p0 + p1) / 2;
        const k = Math.floor(p);
        const t = p - k;
        m = (data[k] || 0) * (1 - t) + (data[k + 1] || 0) * t;
      } else {
        for (let k = Math.floor(p0); k < Math.ceil(p1) && k < data.length; k++) m = Math.max(m, data[k]);
      }
      out[i] = m / 255;
    }
    return out;
  }

  function draw() {
    frame = requestAnimationFrame(draw);
    if (document.hidden) return;
    const an = player.analyser();
    const w = canvas.clientWidth;
    const ht = canvas.clientHeight;
    if (!w || !ht) return;
    const dpr = window.devicePixelRatio || 1;
    if (canvas.width !== Math.round(w * dpr) || canvas.height !== Math.round(ht * dpr)) {
      canvas.width = Math.round(w * dpr);
      canvas.height = Math.round(ht * dpr);
    }
    const ctx = canvas.getContext('2d');
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, ht);
    const { a, b } = colors();
    const grad = ctx.createLinearGradient(0, ht, w, 0);
    grad.addColorStop(0, a);
    grad.addColorStop(1, b);
    ctx.fillStyle = grad;
    ctx.strokeStyle = grad;
    if (!an) {
      ctx.fillStyle = 'rgba(255,255,255,.25)';
      ctx.font = '13px system-ui, sans-serif';
      ctx.textAlign = 'center';
      ctx.fillText('Play a song to see the visualizer', w / 2, ht / 2);
      return;
    }
    if (!freq || freq.length !== an.frequencyBinCount) {
      freq = new Uint8Array(an.frequencyBinCount);
      wave = new Uint8Array(an.fftSize);
    }
    const mode = prefs.mode;
    if (mode === 'wave') {
      an.getByteTimeDomainData(wave);
      ctx.lineWidth = 2.5;
      ctx.lineJoin = 'round';
      ctx.beginPath();
      const step = Math.max(1, Math.floor(wave.length / w));
      for (let x = 0, i = 0; i < wave.length; i += step, x += w / (wave.length / step)) {
        const y = (wave[i] / 255) * ht;
        if (i === 0) ctx.moveTo(x, y);
        else ctx.lineTo(x, y);
      }
      ctx.stroke();
      return;
    }
    an.getByteFrequencyData(freq);
    const sr = an.context.sampleRate;
    if (mode === 'circle') {
      const n = 96;
      const v = bands(n, freq, sr);
      const cx = w / 2;
      const cy = ht / 2;
      const r0 = Math.min(w, ht) * 0.22;
      const len = Math.min(w, ht) * 0.26;
      ctx.lineWidth = Math.max(2, (2 * Math.PI * r0) / n - 2);
      ctx.lineCap = 'round';
      for (let i = 0; i < n; i++) {
        const ang = (i / n) * Math.PI * 2 - Math.PI / 2;
        const l = 2 + v[i] * len;
        ctx.beginPath();
        ctx.moveTo(cx + Math.cos(ang) * r0, cy + Math.sin(ang) * r0);
        ctx.lineTo(cx + Math.cos(ang) * (r0 + l), cy + Math.sin(ang) * (r0 + l));
        ctx.stroke();
      }
      return;
    }
    const barW = 4;
    const gap = 2;
    const n = Math.max(8, Math.floor((w + gap) / (barW + gap)));
    const v = bands(n, freq, sr);
    if (!peaks || peaks.length !== n) peaks = new Float32Array(n);
    for (let i = 0; i < n; i++) {
      peaks[i] = Math.max(v[i], peaks[i] * 0.9); // quick rise, gentle fall
      const val = peaks[i];
      if (mode === 'mirror') {
        const bh = Math.max(2, val * (ht - 8));
        ctx.fillRect(i * (barW + gap), (ht - bh) / 2, barW, bh);
      } else {
        const bh = Math.max(2, val * (ht - 6));
        ctx.fillRect(i * (barW + gap), ht - bh, barW, bh);
      }
    }
  }

  function setOpen(open) {
    prefs.open = open;
    storageSet('playr.viz', prefs);
    root.classList.toggle('hidden', !open);
    cancelAnimationFrame(frame);
    if (open) frame = requestAnimationFrame(draw);
    emit('viz', open);
  }

  on('toggle-viz', () => setOpen(!prefs.open));
  setOpen(!!prefs.open);
}
