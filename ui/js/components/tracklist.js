// A fast, virtualised song list with multi-select, keyboard control and context menus.
import { h, coverEl } from '../dom.js';
import { icon } from '../icons.js';
import { stars } from './stars.js';
import { fmtTime } from '../util.js';
import { player } from '../player.js';
import { on } from '../store.js';
import { go } from '../router.js';
import { trackMenu, rateTracks, deleteTracks, editTags, playFrom } from '../actions.js';
import { openMenu } from './menu.js';
import { columnGrip } from '../layout.js';

const ROW_H = 56;
const PAD_TOP = 6;
const FORMAT_PILL = new Set(['mp4', 'webm', 'mkv', 'm4a', 'wma', 'opus', 'ogg', 'flac', 'wav', 'aac']);

const COLUMNS = [
  { key: 'num', label: '#', cls: 'num-col' },
  { key: 'title', label: 'Title', sort: 'title' },
  { key: 'rating', label: 'Rating', sort: 'rating', grip: '--col-rating' },
  { key: 'listens', label: 'Plays', sort: 'listens', cls: 'right', title: 'Times listened (≥ 80% of the song)', grip: '--col-plays' },
  { key: 'length', label: 'Time', sort: 'length', cls: 'right', grip: '--col-time' },
  { key: 'more', label: '' },
];

export class TrackList {
  /**
   * opts: { context: () => playContext, sort: {key, dir}, onSort(key), empty: Element }
   */
  constructor(opts) {
    this.opts = opts;
    this.tracks = [];
    this.selected = new Set();
    this.anchor = -1;
    this.cursor = -1;
    this.cache = new Map();
    this.frame = 0;
    this.el = h('div', { class: 'tl', tabindex: '0', role: 'grid', 'aria-label': 'Songs' });
    this.el.__list = this;
    this.head = h('div', { class: 'tl-head', role: 'row' });
    this.scroll = h('div', { class: 'tl-scroll' });
    this.spacer = h('div', { class: 'tl-spacer' });
    this.rows = h('div', { class: 'tl-rows' });
    this.emptyEl = null;
    this.spacer.append(this.rows);
    this.scroll.append(this.spacer);
    this.el.append(this.head, this.scroll);
    this.renderHead();

    this.scroll.addEventListener('scroll', () => this.schedule(), { passive: true });
    this.resizeObs = new ResizeObserver(() => this.schedule());
    this.resizeObs.observe(this.scroll);
    this.el.addEventListener('keydown', (e) => this.onKey(e));
    this.rows.addEventListener('click', (e) => this.onClick(e));
    this.rows.addEventListener('pointerdown', (e) => this.onPointerDown(e));
    this.rows.addEventListener('dblclick', (e) => this.onDblClick(e));
    this.rows.addEventListener('contextmenu', (e) => this.onContext(e));
    this.unsubs = [
      on('player', (w) => {
        if (w === 'track' || w === 'state') this.refreshState();
      }),
      on('stats', (id) => {
        if (this.cache.delete(id)) this.schedule();
      }),
    ];
  }

  destroy() {
    this.unsubs.forEach((u) => u());
    this.resizeObs.disconnect();
    cancelAnimationFrame(this.frame);
  }

  renderHead() {
    const { sort } = this.opts;
    this.head.replaceChildren(
      ...COLUMNS.map((c) => {
        const active = sort && c.sort && sort.key === c.sort;
        const el = h('div', { class: `${c.cls || ''} ${c.sort ? 'sortable' : ''} ${active ? 'sorted' : ''}`, title: c.title }, c.label);
        if (active) el.append(icon(sort.dir === 'asc' ? 'chevronDown' : 'chevronDown'));
        if (active) {
          const svg = el.lastChild;
          svg.style.width = '13px';
          svg.style.height = '13px';
          if (sort.dir === 'asc') svg.style.transform = 'rotate(180deg)';
        }
        if (c.sort) el.addEventListener('click', () => this.opts.onSort?.(c.sort));
        if (c.grip) el.append(columnGrip(c.grip));
        return el;
      }),
    );
  }

  setSort(sort) {
    this.opts.sort = sort;
    this.renderHead();
  }

  setTracks(tracks) {
    this.tracks = tracks;
    const byId = new Map(tracks.map((t) => [t.id, t]));
    for (const id of [...this.selected]) if (!byId.has(id)) this.selected.delete(id);
    // Rows are rebuilt when their song object changed (library reload).
    for (const [id, row] of this.cache) if (row._track !== byId.get(id)) this.cache.delete(id);
    if (this.cursor >= tracks.length) this.cursor = tracks.length - 1;
    this.render();
  }

  setEmpty(el) {
    this.opts.empty = el;
  }

  schedule() {
    cancelAnimationFrame(this.frame);
    this.frame = requestAnimationFrame(() => this.render());
  }

  makeRow(t) {
    const ext = (t.ext || '').toLowerCase();
    const row = h(
      'div',
      { class: 'tl-row', role: 'row' },
      h('div', { class: 'c-num' },
        h('span', { class: 'num' }),
        h('span', { class: 'eq' }, h('i'), h('i'), h('i')),
        h('button', { class: 'row-play', title: 'Play', 'aria-label': 'Play' }, icon('play'))),
      h('div', { class: 'c-title' },
        coverEl(t),
        h('div', { class: 'tt' },
          h('div', { class: 't1', title: t.fileName }, t.title, FORMAT_PILL.has(ext) ? h('span', { class: 'pill' }, ext.toUpperCase()) : null),
          h('div', { class: 't2' }, t.band ? h('a', { class: 'band-link', title: `Open ${t.band}` }, t.band) : h('span', { class: 'faint' }, 'Unknown band')))),
      h('div', { class: 'c-rating' }, stars(t.stats, { onRate: (v) => rateTracks(this.ratingTargets(t.id), v) })),
      h('div', { class: 'c-plays', title: `${t.stats.listens} full listens · ${t.stats.skips} skips · ${t.stats.plays} plays` }, t.stats.listens ? String(t.stats.listens) : '–'),
      h('div', { class: 'c-time' }, fmtTime(t.duration)),
      h('div', { class: 'c-more' }, h('button', { class: 'icon-btn small more-btn', title: 'More', 'aria-label': 'More actions' }, icon('more'))),
    );
    row._track = t;
    return row;
  }

  ratingTargets(id) {
    return this.selected.has(id) && this.selected.size > 1 ? [...this.selected] : [id];
  }

  applyState(row, t, i) {
    const playing = player.isPlayingTrack(t.id);
    row.classList.toggle('selected', this.selected.has(t.id));
    row.classList.toggle('playing', playing);
    row.classList.toggle('cursor', i === this.cursor);
    const eq = row.querySelector('.eq');
    eq.classList.toggle('paused', player.state.status !== 'playing');
  }

  render() {
    const n = this.tracks.length;
    if (!n) {
      this.rows.replaceChildren();
      this.spacer.style.height = '0px';
      if (this.opts.empty && this.emptyEl !== this.opts.empty) {
        this.emptyEl?.remove();
        this.emptyEl = this.opts.empty;
        this.scroll.append(this.emptyEl);
      }
      return;
    }
    if (this.emptyEl) {
      this.emptyEl.remove();
      this.emptyEl = null;
    }
    this.spacer.style.height = `${n * ROW_H}px`;
    const top = Math.max(0, this.scroll.scrollTop - PAD_TOP);
    const viewH = this.scroll.clientHeight || 800;
    const start = Math.max(0, Math.floor(top / ROW_H) - 8);
    const end = Math.min(n, Math.ceil((top + viewH) / ROW_H) + 8);
    this.rows.style.transform = `translateY(${start * ROW_H}px)`;
    const frag = document.createDocumentFragment();
    for (let i = start; i < end; i++) {
      const t = this.tracks[i];
      let row = this.cache.get(t.id);
      if (!row || row._track !== t) {
        row = this.makeRow(t);
        this.cache.set(t.id, row);
      }
      row.dataset.i = i;
      row.firstChild.firstChild.textContent = i + 1;
      this.applyState(row, t, i);
      frag.append(row);
    }
    this.rows.replaceChildren(frag);
    if (this.cache.size > 600) {
      const visible = new Set(this.tracks.slice(start, end).map((t) => t.id));
      for (const id of this.cache.keys()) if (!visible.has(id)) this.cache.delete(id);
    }
  }

  refreshState() {
    for (const row of this.rows.children) {
      const i = Number(row.dataset.i);
      if (this.tracks[i]) this.applyState(row, this.tracks[i], i);
    }
  }

  indexOfEvent(e) {
    const row = e.target.closest('.tl-row');
    return row ? Number(row.dataset.i) : -1;
  }

  select(i, e) {
    const t = this.tracks[i];
    if (!t) return;
    if (e?.shiftKey && this.anchor >= 0) {
      const [a, b] = [Math.min(this.anchor, i), Math.max(this.anchor, i)];
      if (!(e.ctrlKey || e.metaKey)) this.selected.clear();
      for (let k = a; k <= b; k++) this.selected.add(this.tracks[k].id);
    } else if (e?.ctrlKey || e?.metaKey) {
      if (this.selected.has(t.id)) this.selected.delete(t.id);
      else this.selected.add(t.id);
      this.anchor = i;
    } else {
      this.selected.clear();
      this.selected.add(t.id);
      this.anchor = i;
    }
    this.cursor = i;
    this.refreshState();
  }

  selectedTracks() {
    return this.tracks.filter((t) => this.selected.has(t.id));
  }

  playAt(i) {
    playFrom(this.tracks, i, this.opts.context?.());
  }

  /** Press on a song and drag up or down to select a whole range (Ctrl adds to the selection). */
  onPointerDown(e) {
    if (e.button !== 0 || e.target.closest('button, .stars, .band-link')) return;
    const start = this.indexOfEvent(e);
    if (start < 0) return;
    const base = e.ctrlKey || e.metaKey ? new Set(this.selected) : new Set();
    let moved = false;
    let lastY = e.clientY;
    let timer = 0;
    const indexAt = (y) => {
      const r = this.scroll.getBoundingClientRect();
      return Math.max(0, Math.min(this.tracks.length - 1, Math.floor((y - r.top + this.scroll.scrollTop - PAD_TOP) / ROW_H)));
    };
    const apply = (j) => {
      this.selected = new Set(base);
      for (let k = Math.min(start, j); k <= Math.max(start, j); k++) this.selected.add(this.tracks[k].id);
      this.anchor = start;
      this.cursor = j;
      this.refreshState();
    };
    const autoScroll = () => {
      const r = this.scroll.getBoundingClientRect();
      const edge = 36;
      let dy = 0;
      if (lastY < r.top + edge) dy = -Math.ceil((r.top + edge - lastY) / 3);
      else if (lastY > r.bottom - edge) dy = Math.ceil((lastY - (r.bottom - edge)) / 3);
      if (dy) {
        this.scroll.scrollTop += dy;
        apply(indexAt(lastY));
      }
      timer = requestAnimationFrame(autoScroll);
    };
    const move = (ev) => {
      lastY = ev.clientY;
      const j = indexAt(ev.clientY);
      if (!moved && j === start) return;
      if (!moved) {
        moved = true;
        this.el.classList.add('drag-selecting');
        timer = requestAnimationFrame(autoScroll);
      }
      apply(j);
    };
    const up = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      cancelAnimationFrame(timer);
      this.el.classList.remove('drag-selecting');
      if (moved) {
        this.suppressClick = true;
        setTimeout(() => (this.suppressClick = false), 0);
        this.el.focus({ preventScroll: true });
      }
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
  }

  onClick(e) {
    if (this.suppressClick) return;
    const i = this.indexOfEvent(e);
    if (i < 0) return;
    const t = this.tracks[i];
    if (e.target.closest('.row-play')) {
      this.playAt(i);
      return;
    }
    if (e.target.closest('.band-link')) {
      go('band', t.bandKey);
      return;
    }
    if (e.target.closest('.more-btn')) {
      if (!this.selected.has(t.id)) this.select(i);
      const r = e.target.closest('.more-btn').getBoundingClientRect();
      this.openContext(r.left - 200, r.bottom + 4);
      return;
    }
    if (e.target.closest('.stars')) return;
    this.select(i, e);
    this.el.focus({ preventScroll: true });
  }

  onDblClick(e) {
    const i = this.indexOfEvent(e);
    if (i < 0 || e.target.closest('button, .stars, .band-link')) return;
    this.playAt(i);
  }

  onContext(e) {
    e.preventDefault();
    const i = this.indexOfEvent(e);
    if (i < 0) return;
    if (!this.selected.has(this.tracks[i].id)) this.select(i);
    this.openContext(e.clientX, e.clientY);
  }

  openContext(x, y) {
    const sel = this.selectedTracks();
    if (!sel.length) return;
    const header = sel.length === 1 ? `${sel[0].band ? sel[0].band + ' — ' : ''}${sel[0].title}` : `${sel.length} songs selected`;
    openMenu(trackMenu(sel, { list: this.tracks, context: this.opts.context?.() }), x, y, header);
  }

  scrollToIndex(i) {
    const top = i * ROW_H + PAD_TOP;
    const viewTop = this.scroll.scrollTop;
    const viewH = this.scroll.clientHeight;
    if (top < viewTop) this.scroll.scrollTop = top - PAD_TOP;
    else if (top + ROW_H > viewTop + viewH) this.scroll.scrollTop = top + ROW_H - viewH + PAD_TOP;
  }

  revealPlaying() {
    const i = this.tracks.findIndex((t) => player.isPlayingTrack(t.id));
    if (i >= 0) {
      this.scroll.scrollTop = Math.max(0, i * ROW_H - this.scroll.clientHeight / 2);
      this.select(i);
    }
  }

  playCursor() {
    const i = this.cursor >= 0 ? this.cursor : this.tracks.findIndex((t) => this.selected.has(t.id));
    if (i >= 0) this.playAt(i);
  }

  selectAll() {
    this.tracks.forEach((t) => this.selected.add(t.id));
    this.refreshState();
  }

  deleteSelected() {
    const sel = this.selectedTracks();
    if (sel.length) deleteTracks(sel);
  }

  editSelected() {
    const sel = this.selectedTracks();
    if (sel.length) editTags(sel.map((t) => t.id));
  }

  onKey(e) {
    const n = this.tracks.length;
    if (!n) return;
    const move = (d) => {
      const i = Math.max(0, Math.min(n - 1, (this.cursor < 0 ? -1 : this.cursor) + d));
      this.select(i, e.shiftKey ? { shiftKey: true } : null);
      this.scrollToIndex(i);
    };
    if (e.key === 'ArrowDown') { e.preventDefault(); move(1); }
    else if (e.key === 'ArrowUp') { e.preventDefault(); move(-1); }
    else if (e.key === 'PageDown') { e.preventDefault(); move(Math.floor(this.scroll.clientHeight / ROW_H)); }
    else if (e.key === 'PageUp') { e.preventDefault(); move(-Math.floor(this.scroll.clientHeight / ROW_H)); }
    else if (e.key === 'Home') { e.preventDefault(); move(-n); }
    else if (e.key === 'End') { e.preventDefault(); move(n); }
    else if (e.key === 'Escape' && this.selected.size) {
      this.selected.clear();
      this.refreshState();
    } else if (e.key === 'ContextMenu' || (e.shiftKey && e.key === 'F10')) {
      e.preventDefault();
      const row = [...this.rows.children].find((r) => Number(r.dataset.i) === this.cursor);
      const rect = (row || this.scroll).getBoundingClientRect();
      this.openContext(rect.left + 80, rect.top + 30);
    }
  }
}
