// Song details: file info, listening stats and recent plays.
import { api, coverOf } from '../api.js';
import { store } from '../store.js';
import { h, coverEl } from '../dom.js';
import { openModal } from '../components/modal.js';
import { stars, describe } from '../components/stars.js';
import { toastError } from '../components/toast.js';
import { fmtTime, fmtLong, fmtSize, fmtDate, fmtAgo } from '../util.js';
import { editTags, rateTracks } from '../actions.js';
import { go } from '../router.js';

function kpi(label, value, sub) {
  return h('div', { class: 'kpi' }, h('div', { class: 'k-label' }, label), h('div', { class: 'k-value' }, value), sub ? h('div', { class: 'k-sub' }, sub) : null);
}

export async function openTrackInfo(id) {
  let d;
  try {
    d = await api.trackDetails(id);
  } catch (e) {
    toastError(e);
    return;
  }
  const t = d.track;
  const s = t.stats;
  const info = d.info;
  const art = coverEl(t, 'art', { src: t.hasCover ? coverOf(t) : null });

  const outcomeLabel = (p) => (p.fraction >= 0.8 ? ['Listened', 'listen'] : p.outcome === 'skip' ? ['Skipped', 'skip'] : ['Partial', 'partial']);
  const plays = d.plays.length
    ? h('div', { class: 'plays-list' },
        d.plays.map((p) => {
          const [label, cls] = outcomeLabel(p);
          return h('div', { class: 'play-row' },
            h('span', null, fmtDate(p.startedAt, true), p.manual ? h('span', { class: 'faint' }, ' · picked by you') : null),
            h('div', { class: `mini-bar ${p.fraction >= 0.8 ? 'full' : ''}`, title: `${Math.round(p.fraction * 100)}% heard` }, h('div', { style: { width: `${Math.round(p.fraction * 100)}%` } })),
            h('span', { class: `outcome ${cls}` }, label));
        }))
    : h('div', { class: 'faint' }, 'No plays yet. Listen to at least 80% of the song and it counts as a play.');

  const body = h(
    'div',
    { style: { display: 'flex', flexDirection: 'column', gap: '18px' } },
    h('div', { class: 'info-top' }, art,
      h('div', { class: 'grow' },
        h('div', { style: { fontSize: '20px', fontWeight: 800 } }, t.title),
        h('div', { class: 'muted' }, t.band
          ? h('a', { href: '#', style: { textDecoration: 'none' }, onClick: (e) => { e.preventDefault(); modal.close(); go('band', t.bandKey); } }, t.band)
          : 'Unknown band'),
        h('div', { style: { marginTop: '10px', display: 'flex', alignItems: 'center', gap: '10px' } },
          stars(s, { onRate: (v) => { rateTracks([t.id], v); modal.close(); }, showNumber: true, size: 18 })),
        h('div', { class: 'field-hint', style: { marginTop: '4px', maxWidth: '440px' } }, describe(s)))),
    h('div', { class: 'kpis' },
      kpi('Plays', s.listens, '≥ 80% listened'),
      kpi('Skips', s.skips, s.plays ? `${Math.round((s.skips / s.plays) * 100)}% of starts` : ''),
      kpi('Usually heard', s.plays ? `${Math.round(s.avgFraction * 100)}%` : '–', 'of the song'),
      kpi('Time listened', fmtLong(s.listenTime), s.lastPlayed ? `last ${fmtAgo(s.lastPlayed)}` : 'never')),
    h('dl', { class: 'info-grid selectable' },
      h('dt', null, 'File'), h('dd', null, t.fileName),
      h('dt', null, 'Folder'), h('dd', null, t.folder),
      h('dt', null, 'Format'), h('dd', null, `${t.ext.toUpperCase()}${info.bitrate ? ` · ${info.bitrate} kbps` : ''} · ${fmtSize(t.size)}`),
      h('dt', null, 'Length'), h('dd', null, fmtTime(info.duration || t.duration)),
      info.album ? [h('dt', null, 'Album'), h('dd', null, info.album)] : null,
      info.year ? [h('dt', null, 'Year'), h('dd', null, String(info.year))] : null,
      info.genre ? [h('dt', null, 'Genre'), h('dd', null, info.genre)] : null,
      info.artist && info.artist !== t.band ? [h('dt', null, 'Artist tag'), h('dd', null, info.artist)] : null,
      h('dt', null, 'Added'), h('dd', null, fmtDate(t.addedAt)),
      s.firstPlayed ? [h('dt', null, 'First played'), h('dd', null, fmtDate(s.firstPlayed))] : null),
    h('div', { class: 'field' }, h('label', null, 'Recent plays'), plays),
  );
  const modal = openModal({
    title: 'Song info',
    body,
    wide: true,
    actions: [
      { label: 'Show in folder', onClick: () => { api.reveal(t.path).catch(toastError); return false; } },
      { label: 'Edit tags', onClick: () => { editTags([t.id]); } },
      { label: 'Close', primary: true },
    ],
  });
  if (!store.byId.has(id)) modal.close();
}
