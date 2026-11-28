// Star ratings: learned ratings show fractional stars; click to set your own.
import { h } from '../dom.js';
import { icon } from '../icons.js';

function row() {
  return [icon('star'), icon('star'), icon('star'), icon('star'), icon('star')];
}

/**
 * stars(stats, { onRate, showNumber }) — onRate(value|null) makes it clickable.
 */
export function stars(stats, { onRate, showNumber = false, size } = {}) {
  const rating = stats?.rating ?? 3;
  const manual = stats?.manualRating != null;
  const el = h('span', { class: `stars ${manual ? 'manual' : ''} ${onRate ? 'editable' : ''}` });
  const wrap = h('span', { class: 'stars-wrap' });
  const bg = h('span', { class: 'star-bg', style: { display: 'inline-flex', gap: '1px' } }, row());
  const fill = h('span', { class: 'stars-fill' }, row());
  fill.style.width = `${(rating / 5) * 100}%`;
  wrap.append(bg, fill);
  el.append(wrap);
  if (size) el.querySelectorAll('svg').forEach((s) => { s.style.width = s.style.height = `${size}px`; });
  if (showNumber) el.append(h('span', { class: 'rating-num' }, rating.toFixed(1)));
  if (stats && 'plays' in stats) el.title = describe(stats);
  if (onRate) {
    el.addEventListener('mousemove', (e) => {
      const r = wrap.getBoundingClientRect();
      const v = Math.max(1, Math.ceil(((e.clientX - r.left) / r.width) * 5));
      fill.style.width = `${(v / 5) * 100}%`;
    });
    el.addEventListener('mouseleave', () => { fill.style.width = `${(rating / 5) * 100}%`; });
    el.addEventListener('click', (e) => {
      e.stopPropagation();
      const r = wrap.getBoundingClientRect();
      const v = Math.max(1, Math.ceil(((e.clientX - r.left) / r.width) * 5));
      onRate(v);
    });
  }
  return el;
}

export function describe(s) {
  if (!s) return '';
  const r = s.rating.toFixed(1);
  if (!s.plays && s.manualRating == null) return `Rating ${r} — not played yet. It adjusts automatically as you listen and skip.`;
  const parts = [];
  if (s.manualRating != null) parts.push(`You rated it ${s.manualRating}★ — listening behaviour nudges it`);
  else parts.push('Learned from how you listen');
  parts.push(`${s.listens} full listen${s.listens === 1 ? '' : 's'}, ${s.skips} skip${s.skips === 1 ? '' : 's'}`);
  if (s.plays) parts.push(`you usually hear ${Math.round(s.avgFraction * 100)}%`);
  return `Rating ${r} — ${parts.join(' · ')}`;
}
