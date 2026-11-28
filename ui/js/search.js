// YouTube Music search in the top bar.
import { api } from './api.js';
import { store, on } from './store.js';
import { h } from './dom.js';
import { icon } from './icons.js';
import { debounce } from './util.js';
import { player, onlineItem } from './player.js';
import { openDownload, findInLibrary } from './dialogs/download.js';
import { toast } from './components/toast.js';

export function initSearch() {
  const box = document.getElementById('search');
  const input = document.getElementById('searchInput');
  const dropdown = document.getElementById('searchDropdown');
  const hint = document.getElementById('searchHint');
  const clearBtn = document.getElementById('searchClear');
  document.querySelector('.search-icon').append(icon('search'));
  clearBtn.append(icon('x'));

  let kind = 'song';
  let results = [];
  let hl = -1;
  let token = 0;
  let loading = false;
  let error = null;
  let lastQuery = '';
  const prepared = new Set();
  const cache = new Map();

  const prepare = (r) => {
    if (!r || prepared.has(r.videoId) || !store.hasYtdlp) return;
    prepared.add(r.videoId);
    api.ytPrepare(r.videoId).catch(() => prepared.delete(r.videoId));
  };

  const open = () => dropdown.classList.remove('hidden');
  const close = () => {
    dropdown.classList.add('hidden');
    hl = -1;
  };

  function play(r) {
    if (!store.hasYtdlp) {
      toast('yt-dlp is needed to play songs from YouTube Music. See Settings → Tools.', { type: 'error' });
      return;
    }
    player.playNow(onlineItem(r));
    close();
    input.blur();
  }

  function render() {
    const q = input.value.trim();
    hint.classList.toggle('hidden', !!input.value);
    clearBtn.classList.toggle('hidden', !input.value);
    if (!q) {
      close();
      return;
    }
    const tabs = h('div', { class: 'segmented' },
      ...[['song', 'Songs'], ['video', 'Videos']].map(([k, label]) => {
        const b = h('button', { class: kind === k ? 'on' : '' }, label);
        b.addEventListener('mousedown', (e) => e.preventDefault());
        b.addEventListener('click', () => {
          kind = k;
          search(true);
        });
        return b;
      }));
    const head = h('div', { class: 'sd-head' }, icon('youtube'), h('span', { class: 'sd-title grow' }, 'YouTube Music'), loading ? h('div', { class: 'spinner' }) : null, tabs);
    head.firstChild.style.cssText = 'width:18px;height:18px;color:#f87171';
    let list;
    if (error) {
      list = h('div', { class: 'sd-empty' }, icon('alert'), h('div', null, error));
    } else if (!results.length) {
      list = h('div', { class: 'sd-empty' }, loading ? h('div', { class: 'spinner big' }) : icon('search'), loading ? 'Searching…' : `No results for “${q}”`);
    } else {
      list = h('div', { class: 'sd-list', role: 'listbox' }, results.map((r, i) => item(r, i)));
    }
    dropdown.replaceChildren(head, list,
      h('div', { class: 'sd-foot' }, h('span', null, h('kbd', null, '↵'), ' play'), h('span', null, h('kbd', null, 'Shift ↵'), ' download'), h('span', null, h('kbd', null, 'Esc'), ' close')));
    open();
  }

  function item(r, i) {
    const cur = player.current();
    const playing = cur?.kind === 'online' && cur.videoId === r.videoId;
    const owned = findInLibrary(r);
    const thumb = h('img', { class: 'sd-thumb', src: r.thumbnail || '', alt: '', loading: 'lazy' });
    thumb.onerror = () => { thumb.style.visibility = 'hidden'; };
    const sub = [r.artist, r.album || r.extra].filter(Boolean).join(' · ');
    const playBtn = h('button', { class: 'icon-btn small', title: 'Play now' }, icon('play'));
    const queueBtn = h('button', { class: 'icon-btn small', title: 'Add to queue' }, icon('addQueue'));
    const dlBtn = h('button', { class: 'icon-btn small', title: 'Download…' }, icon('download'));
    const el = h('div', { class: `sd-item ${i === hl ? 'hl' : ''} ${playing ? 'playing' : ''}`, role: 'option' },
      thumb,
      h('div', { class: 'tt' },
        h('div', { class: 'sd-t1 ellipsis' }, r.title, owned ? h('span', { class: 'pill good', style: { marginLeft: '8px' }, title: owned.fileName }, 'IN LIBRARY') : null),
        h('div', { class: 'sd-t2 ellipsis' }, sub)),
      h('span', { class: 'sd-dur' }, r.durationText || ''),
      h('div', { class: 'sd-actions' }, playBtn, queueBtn, dlBtn));
    el.addEventListener('mousedown', (e) => e.preventDefault()); // keep focus in the input
    el.addEventListener('click', (e) => {
      if (e.target.closest('button') === queueBtn) {
        if (!store.hasYtdlp) return toast('yt-dlp is needed for YouTube Music. See Settings → Tools.', { type: 'error' });
        player.enqueue([onlineItem(r)]);
        prepare(r);
        toast(`Added “${r.title}” to the queue`);
        return;
      }
      if (e.target.closest('button') === dlBtn) {
        close();
        openDownload(r);
        return;
      }
      play(r);
    });
    let hoverTimer;
    el.addEventListener('mouseenter', () => {
      hoverTimer = setTimeout(() => prepare(r), 350);
    });
    el.addEventListener('mouseleave', () => clearTimeout(hoverTimer));
    return el;
  }

  async function search(force = false) {
    const q = input.value.trim();
    if (!q) {
      results = [];
      render();
      return;
    }
    const key = `${kind}|${q.toLowerCase()}`;
    if (!force && key === lastQuery) {
      render();
      return;
    }
    lastQuery = key;
    const my = ++token;
    error = null;
    if (cache.has(key)) {
      results = cache.get(key);
      loading = false;
      hl = -1;
      render();
      prepare(results[0]);
      return;
    }
    loading = true;
    render();
    try {
      const r = await api.ytSearch(q, kind);
      if (my !== token) return;
      results = r;
      cache.set(key, r);
      if (cache.size > 30) cache.delete(cache.keys().next().value);
      hl = -1;
      prepare(results[0]);
    } catch (e) {
      if (my !== token) return;
      error = `Couldn't search YouTube Music: ${e}`;
      results = [];
    } finally {
      if (my === token) {
        loading = false;
        render();
      }
    }
  }
  const searchSoon = debounce(() => search(), 350);

  input.addEventListener('input', () => {
    render();
    searchSoon();
  });
  input.addEventListener('focus', () => {
    if (input.value.trim()) render();
  });
  input.addEventListener('blur', () => setTimeout(() => {
    if (!box.contains(document.activeElement)) close();
  }, 120));
  input.addEventListener('keydown', (e) => {
    const n = results.length;
    if (e.key === 'ArrowDown' && n) {
      e.preventDefault();
      hl = (hl + 1) % n;
      render();
      dropdown.querySelector('.sd-item.hl')?.scrollIntoView({ block: 'nearest' });
      prepare(results[hl]);
    } else if (e.key === 'ArrowUp' && n) {
      e.preventDefault();
      hl = (hl - 1 + n) % n;
      render();
      dropdown.querySelector('.sd-item.hl')?.scrollIntoView({ block: 'nearest' });
    } else if (e.key === 'Enter') {
      e.preventDefault();
      searchSoon.cancel();
      const target = results[hl >= 0 ? hl : 0];
      if (!target) {
        search(true);
        return;
      }
      if (e.shiftKey) {
        close();
        openDownload(target);
      } else {
        play(target);
      }
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      if (!dropdown.classList.contains('hidden')) close();
      else input.blur();
    }
  });
  clearBtn.addEventListener('mousedown', (e) => e.preventDefault());
  clearBtn.addEventListener('click', () => {
    input.value = '';
    results = [];
    lastQuery = '';
    render();
    input.focus();
  });
  document.addEventListener('mousedown', (e) => {
    if (!box.contains(e.target)) close();
  });
  on('player', (w) => {
    if (w === 'track' && !dropdown.classList.contains('hidden')) render();
  });

  return {
    focus() {
      input.focus();
      input.select();
    },
  };
}
