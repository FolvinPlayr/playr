// The play queue panel (right side).
import { player, itemInfo } from './player.js';
import { on } from './store.js';
import { h, coverEl, iconBtn } from './dom.js';
import { icon } from './icons.js';
import { fmtTime, storageGet, storageSet } from './util.js';

const MAX_ROWS = 300;

export function initQueue() {
  const panel = document.getElementById('queuePanel');
  let open = storageGet('playr.queueOpen', false);
  const inner = h('div', { class: 'q-inner' });
  panel.append(inner);
  let dragFrom = -1;

  function row(item, index, current) {
    const info = itemInfo(item);
    const art = info.track ? coverEl(info.track) : coverEl({ bandKey: info.bandKey, title: info.title }, 'cover', { src: info.thumb || null });
    const el = h('div', { class: `q-item ${current ? 'current' : ''}`, draggable: current ? 'false' : 'true', title: `${info.title}${info.band ? ' — ' + info.band : ''}` },
      art,
      h('div', { class: 'tt' },
        h('div', { class: 't1', style: { fontSize: '13px' } }, info.title),
        h('div', { class: 't2' }, [info.band, info.online ? 'online' : null, info.duration ? fmtTime(info.duration) : null].filter(Boolean).join(' · '))),
      current ? h('span', { class: 'eq' + (player.state.status === 'playing' ? '' : ' paused') }, h('i'), h('i'), h('i')) : iconBtn('x', 'Remove from queue', (e) => { e.stopPropagation(); player.removeAt(index); }, 'small'));
    if (!current) el.addEventListener('click', () => player.jump(index));
    el.addEventListener('dragstart', (e) => {
      dragFrom = index;
      el.classList.add('dragging');
      e.dataTransfer.effectAllowed = 'move';
      e.dataTransfer.setData('text/plain', String(index));
    });
    el.addEventListener('dragend', () => {
      el.classList.remove('dragging');
      inner.querySelectorAll('.drop-before, .drop-after').forEach((x) => x.classList.remove('drop-before', 'drop-after'));
    });
    el.addEventListener('dragover', (e) => {
      if (dragFrom < 0) return;
      e.preventDefault();
      const r = el.getBoundingClientRect();
      const after = e.clientY > r.top + r.height / 2;
      el.classList.toggle('drop-after', after);
      el.classList.toggle('drop-before', !after);
    });
    el.addEventListener('dragleave', () => el.classList.remove('drop-before', 'drop-after'));
    el.addEventListener('drop', (e) => {
      e.preventDefault();
      if (dragFrom < 0) return;
      const r = el.getBoundingClientRect();
      const after = e.clientY > r.top + r.height / 2;
      let to = index + (after ? 1 : 0);
      if (dragFrom < to) to -= 1;
      player.move(dragFrom, Math.max(player.state.index + 1, to));
      dragFrom = -1;
    });
    return el;
  }

  function render() {
    panel.classList.toggle('open', open);
    if (!open) return;
    const st = player.state;
    const cur = player.current();
    const upcoming = st.queue.slice(st.index + 1);
    const ctx = st.context;
    inner.replaceChildren(
      h('div', { class: 'q-head' }, h('h3', null, 'Queue'),
        h('div', { style: { display: 'flex', gap: '4px' } },
          upcoming.length ? h('button', { class: 'btn small ghost', onClick: () => player.clearUpcoming() }, 'Clear') : null,
          iconBtn('x', 'Close queue', () => toggle(false)))),
      ctx ? h('div', { class: 'q-context' }, 'Playing from ', h('b', null, ctx.label || ctx.type), st.shuffle ? ' · shuffled' : '') : null,
      h('div', { class: 'q-list' },
        cur ? [h('div', { class: 'q-section' }, 'Now playing'), row(cur, st.index, true)] : h('div', { class: 'q-empty' }, 'Nothing playing yet.'),
        upcoming.length
          ? [h('div', { class: 'q-section' }, `Next up · ${upcoming.length}`), upcoming.slice(0, MAX_ROWS).map((it, i) => row(it, st.index + 1 + i, false)),
             upcoming.length > MAX_ROWS ? h('div', { class: 'q-empty' }, `…and ${upcoming.length - MAX_ROWS} more`) : null]
          : cur ? h('div', { class: 'q-empty' }, 'No more songs queued. Right-click songs → “Play next” or “Add to queue”.') : null),
    );
  }

  function toggle(force) {
    open = force ?? !open;
    storageSet('playr.queueOpen', open);
    render();
  }

  on('toggle-queue', () => toggle());
  on('player', (what) => {
    if (what === 'queue' || what === 'track' || what === 'state') render();
  });
  on('library', render);
  render();
}
