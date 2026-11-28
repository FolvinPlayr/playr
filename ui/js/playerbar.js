// The player bar at the bottom.
import { player, MAX_VOLUME } from './player.js';
import { store, on, emit } from './store.js';
import { h, coverEl, iconBtn } from './dom.js';
import { icon } from './icons.js';
import { api } from './api.js';
import { slider } from './components/slider.js';
import { waveform } from './components/waveform.js';
import { stars } from './components/stars.js';
import { fmtTime } from './util.js';
import { go } from './router.js';
import { rateTracks, openTrackInfo, trackMenu } from './actions.js';
import { openDownload } from './dialogs/download.js';
import { openMenu } from './components/menu.js';
import { hint } from './keys.js';

const peaksCache = new Map();

export function initPlayerBar() {
  const root = document.getElementById('playerbar');
  const art = h('div', { class: 'pb-art', title: 'Show the playing song' }, icon('music'));
  const title = h('div', { class: 'pb-title' }, 'Nothing playing');
  const band = h('div', { class: 'pb-band' }, 'Pick a band and press shuffle');
  const extra = h('div', { class: 'pb-extra' });
  const now = h('div', { class: 'pb-now' }, art, h('div', { class: 'pb-meta' }, title, band, extra));

  const shuffleBtn = iconBtn('shuffle', 'Shuffle', () => player.toggleShuffle());
  const prevBtn = iconBtn('prev', 'Previous', () => player.prev());
  const playBtn = h('button', { class: 'play-btn', 'aria-label': 'Play' }, icon('play'));
  playBtn.addEventListener('click', () => player.toggle());
  const nextBtn = iconBtn('next', 'Next', () => player.next());
  const repeatBtn = iconBtn('repeat', 'Repeat', () => player.cycleRepeat());
  const timeNow = h('span', { class: 'pb-time' }, '0:00');
  const timeTotal = h('span', { class: 'pb-time' }, '0:00');
  const duration = () => (Number.isFinite(player.audio.duration) ? player.audio.duration : player.info()?.duration || 0);
  const wave = waveform({
    format: (f) => fmtTime(f * duration()),
    onSeek: (f) => player.seek(f * duration()),
    onKey: (e) => {
      if (e.key === 'ArrowRight' || e.key === 'ArrowLeft') {
        e.preventDefault();
        e.stopPropagation();
        player.seek(player.audio.currentTime + (e.key === 'ArrowRight' ? 5 : -5));
      }
    },
  });
  const center = h('div', { class: 'pb-center' },
    h('div', { class: 'pb-controls' }, shuffleBtn, prevBtn, playBtn, nextBtn, repeatBtn),
    h('div', { class: 'pb-progress' }, timeNow, wave.el, timeTotal));

  const status = h('div', { class: 'pb-status' });
  const queueBtn = iconBtn('queue', 'Queue', () => emit('toggle-queue'));
  const vizBtn = iconBtn('viz', 'Visualizer', () => emit('toggle-viz'));
  const volBtn = iconBtn('volume', 'Mute', () => player.toggleMute());
  const vol = slider({
    cls: 'volume',
    format: (v) => `${Math.round(v * MAX_VOLUME * 100)}%`,
    onInput: (v) => player.setVolume(v * MAX_VOLUME),
    onCommit: (v) => player.setVolume(v * MAX_VOLUME),
  });
  // Marker at 100 %: everything to the right is a boost.
  vol.el.append(h('div', { class: 'mark', style: { left: `${100 / MAX_VOLUME}%` }, title: '100%' }));
  const volInput = h('input', { class: 'vol-pct', type: 'text', inputmode: 'numeric', 'aria-label': 'Volume in percent', title: 'Type a volume from 0% to 300%' });
  const commitVolInput = () => {
    const n = parseFloat(volInput.value.replace(',', '.').replace('%', ''));
    if (Number.isFinite(n)) player.setVolume(Math.min(MAX_VOLUME * 100, Math.max(0, n)) / 100);
    drawVolume();
  };
  volInput.addEventListener('keydown', (e) => {
    if (e.key === 'Enter') {
      commitVolInput();
      volInput.blur();
    } else if (e.key === 'Escape') {
      drawVolume();
      volInput.blur();
    } else if (e.key === 'ArrowUp' || e.key === 'ArrowDown') {
      e.preventDefault();
      player.setVolume(player.state.volume + (e.key === 'ArrowUp' ? 0.01 : -0.01));
    }
    e.stopPropagation();
  });
  volInput.addEventListener('focus', () => volInput.select());
  volInput.addEventListener('blur', commitVolInput);
  const wheel = (e) => {
    e.preventDefault();
    player.setVolume(player.state.volume + (e.deltaY < 0 ? 0.05 : -0.05));
  };
  vol.el.addEventListener('wheel', wheel, { passive: false });
  volInput.addEventListener('wheel', wheel, { passive: false });
  const right = h('div', { class: 'pb-right' }, status, vizBtn, queueBtn, volBtn, vol.el, volInput);
  on('viz', (open) => vizBtn.classList.toggle('active', open));

  root.append(now, center, right);

  art.addEventListener('click', () => {
    const info = player.info();
    if (info?.track) emit('reveal-playing');
  });
  art.addEventListener('contextmenu', (e) => {
    e.preventDefault();
    const info = player.info();
    if (info?.track) openMenu(trackMenu([info.track]), e.clientX, e.clientY, info.title);
  });

  let waveFor = null;
  async function loadWave(info) {
    const id = info?.track?.id ?? null;
    if (id === waveFor) return;
    waveFor = id;
    if (id == null || !store.hasFfmpeg) {
      wave.setPeaks(null);
      return;
    }
    const key = `${id}:${info.track.mtime}`;
    if (peaksCache.has(key)) {
      wave.setPeaks(peaksCache.get(key));
      return;
    }
    wave.setPeaks(null);
    try {
      const buf = await api.waveform(id);
      const peaks = new Uint8Array(buf);
      peaksCache.set(key, peaks);
      if (peaksCache.size > 200) peaksCache.delete(peaksCache.keys().next().value);
      if (waveFor === id) wave.setPeaks(peaks);
    } catch {
      /* no waveform for this file: plain bars */
    }
  }

  function drawTrack() {
    const info = player.info();
    art.replaceChildren();
    extra.replaceChildren();
    loadWave(info);
    if (!info) {
      art.append(icon('music'));
      title.textContent = 'Nothing playing';
      band.textContent = store.tracks.length ? 'Pick a band and press shuffle' : '';
      return;
    }
    if (info.track) {
      art.append(coverEl(info.track, 'cover', { src: info.cover }));
      art.firstChild.style.cssText = 'width:100%;height:100%;border-radius:0';
    } else if (info.cover) {
      const img = new Image();
      img.src = info.cover;
      img.onerror = () => img.remove();
      art.append(icon('music'), img);
    } else {
      art.append(icon('music'));
    }
    title.textContent = info.title;
    title.title = info.title;
    band.replaceChildren();
    if (info.band) {
      const link = h('a', { title: info.online ? info.band : `Open ${info.band}` }, info.band);
      if (!info.online && info.bandKey) link.addEventListener('click', () => go('band', info.bandKey));
      band.append(link);
    }
    if (info.track) {
      extra.append(stars(info.track.stats, { onRate: (v) => rateTracks([info.track.id], v) }));
      extra.append(iconBtn('info', `Song info & stats${hint('songInfo')}`, () => openTrackInfo(info.track.id), 'small'));
    } else if (info.online) {
      extra.append(
        h('span', { class: 'online-chip', title: 'Streaming from YouTube Music' }, icon('youtube'), 'YouTube Music'),
        h('button', { class: 'btn small primary', title: 'Save this song to a folder', onClick: () => openDownload(info.item) }, icon('download'), 'Download'),
      );
    }
  }

  function drawState() {
    const st = player.state;
    playBtn.replaceChildren(st.status === 'loading' || (st.buffering && st.status === 'playing') ? h('div', { class: 'spinner' }) : icon(st.status === 'playing' ? 'pause' : 'play'));
    playBtn.title = (st.status === 'playing' ? 'Pause' : 'Play') + hint('playPause');
    shuffleBtn.classList.toggle('active', st.shuffle);
    shuffleBtn.title = (st.shuffle ? `Shuffle is on${store.settings.smartShuffle ? ' (smart)' : ''}` : 'Shuffle is off') + hint('shuffle');
    repeatBtn.replaceChildren(icon(st.repeat === 'one' ? 'repeat1' : 'repeat'));
    repeatBtn.classList.toggle('active', st.repeat !== 'off');
    repeatBtn.title = (st.repeat === 'off' ? 'Repeat is off' : st.repeat === 'all' ? 'Repeating the queue' : 'Repeating this song') + hint('repeat');
    prevBtn.title = `Previous${hint('prev')}`;
    nextBtn.title = `Next${hint('next')}`;
    queueBtn.title = `Queue${hint('queue')}`;
    vizBtn.title = `Visualizer${hint('visualizer')}`;
    const it = player.current();
    status.replaceChildren();
    if (st.status === 'loading' && it?.kind === 'online') {
      status.append(h('div', { class: 'spinner' }), 'Getting the stream from YouTube…');
    }
    prevBtn.disabled = !it;
    nextBtn.disabled = !it;
  }

  function drawTime() {
    const a = player.audio;
    const d = duration();
    if (!wave.dragging) {
      wave.setProgress(d ? a.currentTime / d : 0);
      timeNow.textContent = fmtTime(a.currentTime);
    }
    timeTotal.textContent = fmtTime(d);
  }

  function drawVolume() {
    const st = player.state;
    const v = st.muted ? 0 : st.volume;
    vol.set(v / MAX_VOLUME);
    if (document.activeElement !== volInput) volInput.value = `${Math.round(st.volume * 100)}%`;
    volInput.classList.toggle('boost', st.volume > 1);
    volBtn.replaceChildren(icon(st.muted || st.volume === 0 ? 'volumeOff' : st.volume < 0.5 ? 'volumeLow' : 'volume'));
    volBtn.title = (st.muted ? 'Unmute' : 'Mute') + hint('mute');
  }

  on('player', (what) => {
    if (what === 'track') {
      drawTrack();
      drawState();
      drawTime();
    } else if (what === 'state' || what === 'queue') {
      drawState();
    } else if (what === 'time') {
      drawTime();
    } else if (what === 'volume') {
      drawVolume();
    }
  });
  on('stats', (id) => {
    if (player.isPlayingTrack(id)) drawTrack();
  });
  on('library', drawTrack);
  on('settings', () => {
    drawState();
    drawVolume();
    wave.redraw();
  });
  drawTrack();
  drawState();
  drawTime();
  drawVolume();
}
