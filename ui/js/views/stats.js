// Listening stats: headline numbers, plays over time, listening hours, top songs/bands.
import { api } from '../api.js';
import { store } from '../store.js';
import { h, coverEl, bandArt } from '../dom.js';
import { icon } from '../icons.js';
import { fmtLong, fmtNum, fmtAgo, plural, storageGet, storageSet } from '../util.js';
import { registerView, go } from '../router.js';
import { openTrackInfo } from '../actions.js';
import { toastError } from '../components/toast.js';

const RANGES = [
  [7, '7 days'],
  [30, '30 days'],
  [90, '90 days'],
  [365, 'Year'],
  [null, 'All time'],
];
const SVG = 'http://www.w3.org/2000/svg';

function svg(tag, attrs = {}) {
  const el = document.createElementNS(SVG, tag);
  for (const [k, v] of Object.entries(attrs)) el.setAttribute(k, v);
  return el;
}

/** Clean axis ticks: 0, step, 2·step… covering max. */
function niceTicks(max, count = 4) {
  if (max <= 0) return [0, 1];
  // Plays are whole numbers: never use fractional steps.
  const raw = Math.max(1, max / count);
  const mag = 10 ** Math.floor(Math.log10(raw));
  const step = [1, 2, 2.5, 5, 10].map((m) => m * mag).find((s) => s >= raw) || raw;
  const ticks = [];
  for (let v = 0; v <= max + step * 0.001; v += step) ticks.push(Math.round(v * 100) / 100);
  if (ticks.at(-1) < max) ticks.push(ticks.at(-1) + step);
  return ticks;
}

/** A column path with a 4px rounded top and a square base. */
function columnPath(x, y, w, hgt) {
  const r = Math.min(4, w / 2, hgt);
  return `M${x},${y + hgt}V${y + r}Q${x},${y} ${x + r},${y}H${x + w - r}Q${x + w},${y} ${x + w},${y + r}V${y + hgt}Z`;
}

/**
 * Single-series column chart. data: [{ label, value, tip: [strong, secondary] , tick }]
 */
function columnChart(data, { height = 190, unit = 'plays' } = {}) {
  const wrap = h('div', { class: 'chart' });
  const tip = h('div', { class: 'chart-tip hidden' });
  wrap.append(tip);
  const draw = () => {
    wrap.querySelector('svg')?.remove();
    const width = Math.max(240, wrap.clientWidth || 600);
    const m = { top: 8, right: 4, bottom: 24, left: 34 };
    const pw = width - m.left - m.right;
    const ph = height - m.top - m.bottom;
    const max = Math.max(...data.map((d) => d.value), 0);
    const ticks = niceTicks(max);
    const top = ticks.at(-1) || 1;
    const root = svg('svg', { viewBox: `0 0 ${width} ${height}`, width, height, role: 'img', 'aria-label': `Column chart of ${unit}` });
    const axis = svg('g', { class: 'axis' });
    for (const t of ticks) {
      const y = m.top + ph - (t / top) * ph;
      axis.append(svg('line', { class: 'gridline', x1: m.left, x2: width - m.right, y1: y, y2: y, 'stroke-width': 1 }));
      const label = svg('text', { x: m.left - 8, y: y + 4, 'text-anchor': 'end' });
      label.textContent = fmtNum(t);
      axis.append(label);
    }
    root.append(axis);
    const slot = pw / data.length;
    const bw = Math.max(1, Math.min(24, slot - 2));
    const bars = svg('g');
    const hits = svg('g');
    data.forEach((d, i) => {
      const x = m.left + i * slot + (slot - bw) / 2;
      const bh = (d.value / top) * ph;
      let bar = null;
      if (d.value > 0) {
        bar = svg('path', { class: 'bar', d: columnPath(x, m.top + ph - bh, bw, Math.max(bh, 1)) });
        bars.append(bar);
      }
      const hit = svg('rect', { class: 'hit', x: m.left + i * slot, y: m.top, width: slot, height: ph });
      const show = () => {
        bar?.classList.add('hot');
        tip.replaceChildren(h('b', null, d.tip[0]), h('span', { class: 'muted' }, ` · ${d.tip[1]}`));
        tip.style.left = `${x + bw / 2}px`;
        tip.style.top = `${m.top + ph - bh}px`;
        tip.classList.remove('hidden');
      };
      const hide = () => {
        bar?.classList.remove('hot');
        tip.classList.add('hidden');
      };
      hit.addEventListener('pointerenter', show);
      hit.addEventListener('pointerleave', hide);
      hits.append(hit);
      if (d.tick) {
        const label = svg('text', { x: m.left + i * slot + slot / 2, y: height - 6, 'text-anchor': 'middle' });
        label.textContent = d.tick;
        axis.append(label);
      }
    });
    root.append(bars, hits);
    wrap.prepend(root);
  };
  const ro = new ResizeObserver(() => draw());
  ro.observe(wrap);
  wrap.disconnectChart = () => ro.disconnect();
  return wrap;
}

function dateOf(day) {
  const [y, mo, d] = day.split('-').map(Number);
  return new Date(y, mo - 1, d);
}
const shortDate = (dt) => dt.toLocaleDateString(undefined, { month: 'short', day: 'numeric' });

/** Daily stats → columns (weekly buckets for long ranges). */
function timeSeries(daily) {
  let buckets = daily.map((d) => ({ start: dateOf(d.day), listens: d.listens, minutes: d.minutes, days: 1 }));
  if (buckets.length > 120) {
    const weeks = [];
    for (let i = 0; i < buckets.length; i += 7) {
      const chunk = buckets.slice(i, i + 7);
      weeks.push({ start: chunk[0].start, listens: chunk.reduce((s, c) => s + c.listens, 0), minutes: chunk.reduce((s, c) => s + c.minutes, 0), days: chunk.length });
    }
    buckets = weeks;
  }
  const every = Math.max(1, Math.ceil(buckets.length / 7));
  return buckets.map((b, i) => ({
    value: b.listens,
    tick: i % every === 0 ? shortDate(b.start) : '',
    tip: [plural(b.listens, 'play'), `${b.days > 1 ? 'week of ' : ''}${shortDate(b.start)} · ${fmtLong(b.minutes * 60)}`],
    bucket: b,
  }));
}

function tile(label, value, sub) {
  return h('div', { class: 'tile' }, h('div', { class: 't-label' }, label), h('div', { class: 't-value' }, value), sub ? h('div', { class: 't-sub' }, sub) : null);
}

function rankRow(pos, art, title, subtitle, value, valueSub, fraction, onClick, skip = false) {
  return h('div', { class: 'rank', onClick, title: typeof title === 'string' ? title : '' },
    h('div', { class: 'pos' }, pos),
    art,
    h('div', { class: 'grow' },
      h('div', { class: 't1', style: { fontSize: '13.5px' } }, title),
      h('div', { class: 't2' }, subtitle),
      h('div', { class: `meter ${skip ? 'skip' : ''}` }, h('div', { style: { width: `${Math.max(2, fraction * 100)}%` } }))),
    h('div', { class: 'val' }, h('b', null, value), h('div', null, valueSub)));
}

function trackArt(r) {
  const t = store.byId.get(r.id);
  if (t) return coverEl(t);
  return coverEl({ bandKey: r.bandKey, title: r.title }, 'cover', { src: r.thumbnail || null });
}

function renderStats(container) {
  const view = h('div', { class: 'view' });
  const scroll = h('div', { class: 'view-scroll' });
  view.append(scroll);
  container.append(view);
  let days = storageGet('playr.statsRange', 30);
  let tableMode = false;
  const charts = [];

  const seg = h('div', { class: 'segmented', role: 'group', 'aria-label': 'Time range' });
  const drawSeg = () => seg.replaceChildren(...RANGES.map(([d, label]) => {
    const b = h('button', { class: d === days ? 'on' : '' }, label);
    b.addEventListener('click', () => {
      days = d;
      storageSet('playr.statsRange', d);
      drawSeg();
      load();
    });
    return b;
  }));
  drawSeg();
  const body = h('div', { class: 'stats-body' });
  scroll.append(h('div', { class: 'page', style: { maxWidth: '1280px' } },
    h('div', { class: 'stats-head' },
      h('div', null, h('h1', { class: 'page-title' }, 'Stats'),
        h('p', { class: 'page-sub', style: { margin: 0 } }, 'A song counts as played once you\'ve heard at least 80% of it. Skips and how much you hear shape each song\'s rating.')),
      seg),
    body));

  function render(s) {
    charts.forEach((c) => c.disconnectChart?.());
    charts.length = 0;
    const t = s.totals;
    if (!t.plays) {
      body.replaceChildren(h('div', { class: 'card' }, h('div', { class: 'empty-state' }, icon('stats'),
        h('h3', null, days ? 'No listening in this period' : 'No listening history yet'),
        h('div', null, 'Play some songs — stats appear here as you listen.'))));
      return;
    }
    const skipRate = t.plays ? Math.round((t.skips / t.plays) * 100) : 0;
    const series = timeSeries(s.daily);
    const daily = columnChart(series, { unit: 'plays per day' });
    charts.push(daily);
    const dailyTable = h('div', { class: 'table-wrap' }, h('table', { class: 'data-table' },
      h('thead', null, h('tr', null, h('th', null, series.length > 120 || s.daily.length > 120 ? 'Week of' : 'Day'), h('th', { class: 'num' }, 'Plays'), h('th', { class: 'num' }, 'Time'))),
      h('tbody', null, [...series].reverse().map((d) => h('tr', null,
        h('td', null, shortDate(d.bucket.start)), h('td', { class: 'num' }, fmtNum(d.value)), h('td', { class: 'num' }, fmtLong(d.bucket.minutes * 60)))))));
    const chartToggle = h('div', { class: 'segmented' });
    const dailyBody = h('div');
    const showDaily = () => {
      dailyBody.replaceChildren(tableMode ? dailyTable : daily);
      chartToggle.replaceChildren(
        ...['Chart', 'Table'].map((label, i) => {
          const b = h('button', { class: (i === 1) === tableMode ? 'on' : '' }, label);
          b.addEventListener('click', () => { tableMode = i === 1; showDaily(); });
          return b;
        }));
    };
    showDaily();

    const hourData = s.hours.map((n, hr) => ({
      value: n,
      tick: hr % 6 === 0 ? `${String(hr).padStart(2, '0')}:00` : '',
      tip: [plural(n, 'play'), `${String(hr).padStart(2, '0')}:00–${String(hr).padStart(2, '0')}:59`],
    }));
    const hours = columnChart(hourData, { height: 160, unit: 'plays by hour of day' });
    charts.push(hours);
    const peak = s.hours.indexOf(Math.max(...s.hours));

    const maxTrack = Math.max(1, ...s.topTracks.map((r) => r.listens));
    const maxBand = Math.max(1, ...s.topBands.map((b) => b.listens));
    const topTracks = s.topTracks.length
      ? s.topTracks.map((r, i) => rankRow(i + 1, trackArt(r), r.title, r.online ? `${r.band} · online` : r.band || 'Unknown band',
          fmtNum(r.listens), r.listens === 1 ? 'play' : 'plays', r.listens / maxTrack,
          () => (store.byId.has(r.id) ? openTrackInfo(r.id) : null)))
      : [h('div', { class: 'faint' }, 'Nothing played to 80% yet.')];
    const topBands = s.topBands.length
      ? s.topBands.map((b, i) => {
          const band = store.bandByKey.get(b.bandKey);
          const art = band ? bandArt(band, 'cover') : coverEl({ bandKey: b.bandKey, title: b.band });
          return rankRow(i + 1, art, b.band, `${plural(b.songs, 'song')} · ${fmtLong(b.listenTime)}`,
            fmtNum(b.listens), b.listens === 1 ? 'play' : 'plays', b.listens / maxBand,
            () => (band ? go('band', b.bandKey) : null));
        })
      : [h('div', { class: 'faint' }, 'No bands yet.')];
    const skipped = s.mostSkipped.length
      ? s.mostSkipped.map((r, i) => {
          const rate = r.skips / Math.max(1, r.plays);
          return rankRow(i + 1, trackArt(r), r.title, r.band || 'Unknown band', `${Math.round(rate * 100)}%`,
            `${r.skips} of ${plural(r.plays, 'play')}`, rate, () => (store.byId.has(r.id) ? openTrackInfo(r.id) : null), true);
        })
      : [h('div', { class: 'faint' }, 'No song has been skipped twice yet.')];
    const recent = s.recent.length
      ? s.recent.map((p) => {
          const listened = p.fraction >= 0.8;
          const [label, cls] = listened ? ['Listened', 'listen'] : p.outcome === 'skip' ? ['Skipped', 'skip'] : ['Partial', 'partial'];
          return h('div', { class: 'recent-row', title: `${Math.round(p.fraction * 100)}% heard` },
            trackArt({ id: p.trackId, title: p.title, bandKey: '', thumbnail: p.thumbnail }),
            h('div', { class: 'grow' }, h('div', { class: 't1', style: { fontSize: '13.5px' } }, p.title),
              h('div', { class: 't2' }, `${p.band || 'Unknown band'}${p.online ? ' · online' : ''}${p.present ? '' : ' · file removed'}`)),
            h('div', { class: 'faint', style: { fontSize: '12px', textAlign: 'right' } }, fmtAgo(p.startedAt)),
            h('span', { class: `outcome ${cls}` }, `${label} · ${Math.round(p.fraction * 100)}%`));
        })
      : [];

    body.replaceChildren(
      h('div', { class: 'stat-tiles' },
        tile('Plays', fmtNum(t.listens), `${fmtNum(t.plays)} songs started`),
        tile('Listening time', fmtLong(t.listenTime), days ? `in the last ${days === 365 ? 'year' : `${days} days`}` : t.firstPlay ? `since ${new Date(t.firstPlay * 1000).toLocaleDateString()}` : ''),
        tile('Songs played', fmtNum(t.songsPlayed), `from ${plural(t.bandsPlayed, 'band')}`),
        tile('Skip rate', `${skipRate}%`, `${plural(t.skips, 'skip')} before 80%`)),
      h('div', { class: 'card' },
        h('div', { class: 'chart-card-head' }, h('h3', null, icon('stats'), series.length && s.daily.length > 120 ? 'Plays per week' : 'Plays per day'), chartToggle),
        dailyBody),
      h('div', { class: 'stats-grid' },
        h('div', { class: 'card' }, h('h3', null, icon('music'), 'Top songs'), h('p', { class: 'card-sub' }, 'Most full listens in this period'), topTracks),
        h('div', { class: 'card' }, h('h3', null, icon('bands'), 'Top bands'), h('p', { class: 'card-sub' }, 'Full listens across all their songs'), topBands),
        h('div', { class: 'card' }, h('h3', null, icon('clock'), 'When you listen'),
          h('p', { class: 'card-sub' }, `Plays by hour of the day${Math.max(...s.hours) ? ` — busiest around ${String(peak).padStart(2, '0')}:00` : ''}`), hours),
        h('div', { class: 'card' }, h('h3', null, icon('skip'), 'Skipped most'), h('p', { class: 'card-sub' }, 'Share of plays you skipped before 80% (at least 2 skips)'), skipped),
        h('div', { class: 'card', style: { gridColumn: '1 / -1' } }, h('h3', null, icon('headphones'), 'Recently played'),
          h('p', { class: 'card-sub' }, 'Your last 40 plays and how much of each you heard'), recent.length ? recent : h('div', { class: 'faint' }, 'Nothing yet.'))),
    );
  }

  let token = 0;
  async function load() {
    const my = ++token;
    body.classList.add('loading');
    try {
      const s = await api.stats(days);
      if (my !== token) return;
      render(s);
    } catch (e) {
      toastError(e, "Couldn't load stats");
    } finally {
      if (my === token) body.classList.remove('loading');
    }
  }
  load();
  return {
    update() { /* stats refresh when the range changes or the page is reopened */ },
    destroy() {
      charts.forEach((c) => c.disconnectChart?.());
    },
  };
}

registerView('stats', renderStats);
