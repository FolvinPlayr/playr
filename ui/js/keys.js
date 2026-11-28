// Keyboard shortcuts: defaults, user overrides (saved in settings), and key-combo helpers.
import { store } from './store.js';

/** [id, label, default combos] — combos use KeyboardEvent.code, so they work on any keyboard layout. */
export const ACTIONS = [
  ['playPause', 'Play / pause', ['Space']],
  ['next', 'Next song', ['Ctrl+ArrowRight']],
  ['prev', 'Previous song', ['Ctrl+ArrowLeft']],
  ['seekFwd', 'Jump forward 10 s', ['Shift+ArrowRight']],
  ['seekBack', 'Jump back 10 s', ['Shift+ArrowLeft']],
  ['volUp', 'Volume up 5%', ['Ctrl+ArrowUp']],
  ['volDown', 'Volume down 5%', ['Ctrl+ArrowDown']],
  ['mute', 'Mute / unmute', ['KeyM']],
  ['shuffle', 'Shuffle on / off', ['Ctrl+KeyS']],
  ['repeat', 'Change repeat mode', ['Ctrl+KeyR']],
  ['search', 'Search YouTube Music', ['Ctrl+KeyK', 'Slash']],
  ['filter', 'Filter the current list', ['Ctrl+KeyF']],
  ['queue', 'Show / hide the queue', ['Ctrl+KeyQ']],
  ['visualizer', 'Show / hide the visualizer', ['KeyV']],
  ['back', 'Go back', ['Alt+ArrowLeft']],
  ['goSongs', 'Open All songs', ['Alt+Digit1']],
  ['goBands', 'Open Bands', ['Alt+Digit2']],
  ['goStats', 'Open Stats', ['Alt+Digit3']],
  ['playSelected', 'Play the selected song', ['Enter']],
  ['editTags', 'Edit tags of selected songs', ['F2']],
  ['songInfo', 'Song info & stats', ['KeyI']],
  ['deleteSongs', 'Delete selected songs', ['Delete']],
  ['selectAll', 'Select all songs in the list', ['Ctrl+KeyA']],
  ['zoomIn', 'Make everything bigger', ['Ctrl+Equal']],
  ['zoomOut', 'Make everything smaller', ['Ctrl+Minus']],
  ['zoomReset', 'Reset interface size', ['Ctrl+Digit0']],
];

const DEFAULTS = Object.fromEntries(ACTIONS.map(([id, , combos]) => [id, combos]));
export const labelOf = (id) => ACTIONS.find((a) => a[0] === id)?.[1] || id;

/** Set while the settings page is recording a new shortcut. */
export const capture = { active: false };

const MODIFIERS = new Set(['ControlLeft', 'ControlRight', 'ShiftLeft', 'ShiftRight', 'AltLeft', 'AltRight', 'MetaLeft', 'MetaRight']);

export function comboOf(e) {
  if (!e.code || MODIFIERS.has(e.code)) return null;
  const parts = [];
  if (e.ctrlKey || e.metaKey) parts.push('Ctrl');
  if (e.altKey) parts.push('Alt');
  if (e.shiftKey) parts.push('Shift');
  parts.push(e.code);
  return parts.join('+');
}

const NAMES = {
  Space: 'Space', Slash: '/', Backslash: '\\', Equal: '=', Minus: '-', Comma: ',', Period: '.', Semicolon: ';',
  Quote: "'", Backquote: '`', BracketLeft: '[', BracketRight: ']', ArrowRight: '→', ArrowLeft: '←', ArrowUp: '↑',
  ArrowDown: '↓', Enter: 'Enter', Escape: 'Esc', Delete: 'Delete', Backspace: 'Backspace', Tab: 'Tab',
  PageUp: 'Page Up', PageDown: 'Page Down', Home: 'Home', End: 'End', Insert: 'Insert',
  MediaPlayPause: 'Media Play', MediaTrackNext: 'Media Next', MediaTrackPrevious: 'Media Prev',
};

/** "Ctrl+KeyK" → "Ctrl + K" */
export function prettyCombo(combo) {
  return combo
    .split('+')
    .map((p) => NAMES[p] || p.replace(/^Key/, '').replace(/^Digit/, '').replace(/^Numpad/, 'Num '))
    .join(' + ');
}

export function bindingsFor(id) {
  const custom = store.settings.keybinds?.[id];
  return Array.isArray(custom) ? custom : DEFAULTS[id] || [];
}

export function isCustom(id) {
  return Array.isArray(store.settings.keybinds?.[id]);
}

export function actionFor(combo) {
  return ACTIONS.find(([id]) => bindingsFor(id).includes(combo))?.[0] || null;
}

/** " (Ctrl + S)" for tooltips, or "" when the action has no key. */
export function hint(id) {
  const b = bindingsFor(id)[0];
  return b ? ` (${prettyCombo(b)})` : '';
}

/** Full override map after changing one action, removing the combo from any other action. */
export function withBinding(id, index, combo) {
  const map = { ...(store.settings.keybinds || {}) };
  let moved = null;
  if (combo) {
    for (const [other] of ACTIONS) {
      if (other === id) continue;
      const list = bindingsFor(other);
      if (list.includes(combo)) {
        map[other] = list.filter((c) => c !== combo);
        moved = other;
      }
    }
  }
  const mine = [...bindingsFor(id)];
  if (combo) mine[index] = combo;
  else mine.splice(index, 1);
  map[id] = [...new Set(mine.filter(Boolean))];
  return { map, moved };
}

export function withoutCustom(id) {
  const map = { ...(store.settings.keybinds || {}) };
  delete map[id];
  return map;
}
