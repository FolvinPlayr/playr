// First-run screen.
import { h, btn } from '../dom.js';
import { icon } from '../icons.js';
import { setSettings } from '../store.js';
import { registerView, go } from '../router.js';
import { addLibraryFolderFlow } from '../actions.js';

function renderWelcome(container) {
  const choose = btn('Choose my music folder', {
    cls: 'primary big',
    icon: 'folderPlus',
    onClick: async () => {
      const s = await addLibraryFolderFlow();
      if (s) {
        setSettings(s);
        go('bands', null, { replace: true });
      }
    },
  });
  container.append(
    h('div', { class: 'view welcome' },
      h('div', { class: 'welcome-card' },
        h('div', { class: 'welcome-logo' }, icon('logo')),
        h('h1', null, 'Welcome to Playr'),
        h('p', null, 'Point Playr at the folder where you keep your music. Songs named like this are grouped by band automatically:'),
        h('div', { class: 'example' }, h('span', { class: 'b' }, 'ALESTORM'), h('span', null, 'chomp chomp.mp3')),
        choose,
        h('div', { class: 'steps' },
          h('div', { class: 'step' }, h('b', null, 'Shuffle a band'), 'Open Bands and hit shuffle on the one you\'re in the mood for.'),
          h('div', { class: 'step' }, h('b', null, 'Folders become playlists'), 'Any folder can be a playlist that updates itself when files change.'),
          h('div', { class: 'step' }, h('b', null, 'Ratings learn'), 'Skips and full listens adjust each song\'s rating over time.')))),
  );
  return {};
}

registerView('welcome', renderWelcome);
