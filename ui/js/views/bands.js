// The band grid: pick a band and shuffle it, or mix several bands together.
import { store, mergeSuggestions, dismissMerge } from '../store.js';
import { h, bandArt, btn } from '../dom.js';
import { icon } from '../icons.js';
import { openMenu } from '../components/menu.js';
import { player, localItem } from '../player.js';
import { norm, plural, storageGet, storageSet, fmtNum } from '../util.js';
import { bandMenu, shuffleBand } from '../actions.js';
import { mergeBands } from '../dialogs/merge.js';
import { registerView, go } from '../router.js';
import { getSize, setSize } from '../layout.js';

const SORTS = {
  name: ['Name A–Z', (a, b) => a.unknown - b.unknown || a.name.localeCompare(b.name, undefined, { sensitivity: 'base' })],
  songs: ['Most songs', (a, b) => b.count - a.count],
  listens: ['Most played', (a, b) => b.listens - a.listens || b.plays - a.plays],
  rating: ['Highest rated', (a, b) => b.rating - a.rating],
  added: ['Recently added', (a, b) => b.addedAt - a.addedAt],
  played: ['Recently played', (a, b) => b.lastPlayed - a.lastPlayed],
};

function renderBands(container) {
  const view = h('div', { class: 'view' });
  const scroller = h('div', { class: 'view-scroll' });
  view.append(scroller);
  container.append(view);
  let sortKey = storageGet('playr.bandSort', 'name');
  let query = '';
  let mixing = false;
  const picked = new Set();

  const filterInput = h('input', { class: 'input', placeholder: 'Find a band…', spellcheck: 'false', 'aria-label': 'Find a band' });
  const sortSelect = h('select', { class: 'select', 'aria-label': 'Sort bands' }, Object.entries(SORTS).map(([k, [label]]) => h('option', { value: k }, label)));
  sortSelect.value = sortKey;
  const mixBtn = btn('Mix bands', { icon: 'shuffle', title: 'Pick several bands and shuffle them together' });
  const count = h('span', { class: 'count' });
  const header = h('div', { class: 'page', style: { paddingBottom: '0', maxWidth: 'none' } },
    h('h1', { class: 'page-title' }, 'Bands'),
    h('p', { class: 'page-sub' }, 'Pick a band to shuffle just their songs — or mix a few bands together.'));
  const sizeRange = h('input', { type: 'range', min: '110', max: '340', step: '10', value: String(Math.round(getSize('--card-size', 176))), title: 'Card size', 'aria-label': 'Card size' });
  sizeRange.addEventListener('input', () => setSize('--card-size', Number(sizeRange.value)));
  const sizeCtl = h('label', { class: 'range-row faint', style: { fontSize: '12px' } }, icon('bands'), sizeRange);
  sizeCtl.firstChild.style.cssText = 'width:15px;height:15px';
  const toolbar = h('div', { class: 'toolbar' }, h('div', { class: 'filter' }, icon('search'), filterInput), sortSelect, mixBtn, sizeCtl, count);
  const suggestions = h('div', { style: { padding: '0 32px' } });
  const grid = h('div', { class: 'band-grid' });
  const mixBar = h('div', { class: 'mix-bar hidden' });
  scroller.append(header, toolbar, suggestions, grid);
  view.append(mixBar);

  filterInput.addEventListener('input', () => { query = norm(filterInput.value.trim()); drawGrid(); });
  sortSelect.addEventListener('change', () => { sortKey = sortSelect.value; storageSet('playr.bandSort', sortKey); drawGrid(); });
  mixBtn.addEventListener('click', () => setMixing(!mixing));

  function setMixing(on) {
    mixing = on;
    picked.clear();
    grid.classList.toggle('mixing', on);
    mixBtn.classList.toggle('primary', on);
    mixBtn.lastChild.textContent = on ? 'Done' : 'Mix bands';
    drawGrid();
    drawMixBar();
  }

  function drawMixBar() {
    if (!mixing) {
      mixBar.classList.add('hidden');
      return;
    }
    const bands = [...picked].map((k) => store.bandByKey.get(k)).filter(Boolean);
    const songs = bands.reduce((s, b) => s + b.count, 0);
    mixBar.classList.remove('hidden');
    mixBar.replaceChildren(
      h('span', null, bands.length ? h('b', null, `${plural(bands.length, 'band')} · ${plural(songs, 'song')}`) : 'Click bands to add them to your mix'),
      btn('Shuffle mix', {
        cls: 'primary',
        icon: 'shuffle',
        disabled: bands.length < 1,
        onClick: () => {
          const ids = bands.flatMap((b) => b.tracks.map((t) => t.id));
          const label = bands.length <= 3 ? bands.map((b) => b.name).join(' + ') : `${bands.length} bands`;
          player.playItems(ids.map(localItem), {
            shuffle: true,
            context: { type: 'mix', keys: bands.map((b) => b.key), label },
          });
          setMixing(false);
        },
      }),
      btn('Cancel', { cls: 'ghost', onClick: () => setMixing(false) }),
    );
  }

  function drawSuggestions() {
    const list = mergeSuggestions();
    suggestions.replaceChildren();
    if (!list.length) return;
    let expanded = false;
    const card = h('div', { class: 'card', style: { marginBottom: '8px' } });
    const draw = () => {
      const rows = (expanded ? list : list.slice(0, 3)).map((s) => {
        const row = h('div', { class: 'alias-row' }, icon('merge'),
          h('div', { class: 'grow' }, h('b', null, s.from.name), h('span', { class: 'muted' }, ` (${plural(s.from.count, 'song')}) looks like `), h('b', null, s.into.name), h('span', { class: 'muted' }, ` (${plural(s.into.count, 'song')})`)),
          btn('Merge', { cls: 'small primary', onClick: async () => { if (await mergeBands(s.from, s.into)) row.remove(); } }),
          btn('Not the same', { cls: 'small ghost', onClick: () => { dismissMerge(s.id); row.remove(); } }));
        return row;
      });
      card.replaceChildren(
        h('h3', null, icon('sparkles'), `${plural(list.length, 'band name')} that look like typos`),
        h('p', { class: 'card-sub' }, 'Merging shows the songs under one band. Your files are not renamed, and you can undo it in Settings.'),
        ...rows,
        list.length > 3 ? btn(expanded ? 'Show fewer' : `Show all ${list.length}`, { cls: 'small ghost', onClick: () => { expanded = !expanded; draw(); } }) : null,
      );
    };
    draw();
    suggestions.append(card);
  }

  function card(b) {
    const fab = h('button', { class: 'fab', title: `Shuffle ${b.name}`, 'aria-label': `Shuffle ${b.name}` }, icon('shuffle'));
    fab.addEventListener('click', (e) => {
      e.stopPropagation();
      shuffleBand(b);
    });
    const el = h('div', { class: `band-card ${picked.has(b.key) ? 'picked' : ''}`, title: b.name, tabindex: '0' },
      h('div', { style: { position: 'relative' } }, bandArt(b), fab, h('div', { class: 'pick' }, icon('check'))),
      h('div', { class: 'band-name' }, b.name),
      h('div', { class: 'band-meta' },
        h('span', null, plural(b.count, 'song')),
        b.listens ? h('span', null, `· ${fmtNum(b.listens)} plays`) : null,
        h('span', null, '·'), icon('star'), h('span', null, b.rating.toFixed(1))));
    el.addEventListener('click', () => {
      if (mixing) {
        if (picked.has(b.key)) picked.delete(b.key);
        else picked.add(b.key);
        el.classList.toggle('picked', picked.has(b.key));
        drawMixBar();
      } else {
        go('band', b.key);
      }
    });
    el.addEventListener('keydown', (e) => {
      if (e.key === 'Enter') el.click();
    });
    el.addEventListener('contextmenu', (e) => {
      e.preventDefault();
      openMenu(bandMenu(b), e.clientX, e.clientY, b.name);
    });
    return el;
  }

  function drawGrid() {
    const bands = store.bands.filter((b) => !query || norm(b.name).includes(query));
    bands.sort(SORTS[sortKey]?.[1] || SORTS.name[1]);
    count.textContent = query ? `${bands.length} of ${plural(store.bands.length, 'band')}` : plural(store.bands.filter((b) => !b.unknown).length, 'band');
    grid.replaceChildren(...bands.map(card));
    if (!bands.length) {
      grid.append(h('div', { class: 'empty-state', style: { gridColumn: '1 / -1' } }, icon('bands'),
        h('h3', null, store.bands.length ? 'No band matches' : 'No bands yet'),
        h('div', null, store.bands.length ? 'Try a different spelling.' : 'Bands come from file names like “ALESTORM chomp chomp.mp3”.')));
    }
  }

  drawSuggestions();
  drawGrid();
  requestAnimationFrame(() => filterInput.focus({ preventScroll: true }));
  return {
    update() {
      drawSuggestions();
      drawGrid();
      drawMixBar();
    },
    focusFilter() {
      filterInput.focus();
      filterInput.select();
    },
  };
}

registerView('bands', renderBands);
