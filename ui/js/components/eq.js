// The little "now playing" bars next to the playing song (in song lists and the queue).
// They're moved by a slow timer instead of a CSS animation: an endless CSS animation makes
// the WebView redraw at the monitor's refresh rate (60–144+ times a second) for three tiny bars.
import { player } from '../player.js';
import { on } from '../store.js';

const STEP_MS = 125; // 8 updates a second still reads as "bouncing"
const OFFSETS = [0, 0.4, 0.7]; // per-bar phase, so they don't move in unison
const LOW = 4 / 14; // resting height, as a fraction of the full bar

let timer = 0;
let t = 0;

function tick() {
  t = (t + STEP_MS / 1000) % 1;
  for (const eq of document.querySelectorAll('.eq:not(.paused)')) {
    if (!eq.offsetParent) continue; // not on screen
    eq.querySelectorAll('i').forEach((bar, i) => {
      const p = (t + OFFSETS[i % OFFSETS.length]) % 1;
      const wave = 1 - Math.abs(1 - 2 * p); // 0 → 1 → 0 over one second
      bar.style.transform = `scaleY(${(LOW + (1 - LOW) * wave).toFixed(3)})`;
    });
  }
}

function sync() {
  const run = player.state.status === 'playing' && !document.hidden;
  if (run && !timer) timer = setInterval(tick, STEP_MS);
  else if (!run && timer) {
    clearInterval(timer);
    timer = 0;
  }
}

export function initEq() {
  on('player', (what) => {
    if (what === 'state' || what === 'track') sync();
  });
  document.addEventListener('visibilitychange', sync);
  sync();
}
