// Downloads & tasks popover in the top bar.
import { api, listen } from './api.js';
import { store, on } from './store.js';
import { h } from './dom.js';
import { icon } from './icons.js';
import { toast } from './components/toast.js';

const KIND_ICON = { download: 'download', convert: 'convert', tags: 'tag' };

export function initJobs() {
  const btnEl = document.getElementById('jobsBtn');
  const pop = document.getElementById('jobsPopover');
  const badge = document.getElementById('jobsBadge');
  btnEl.prepend(icon('download'));
  let openState = false;
  const known = new Map();

  function render() {
    const jobs = store.jobs;
    const running = jobs.filter((j) => j.status === 'running');
    badge.classList.toggle('hidden', !running.length);
    badge.textContent = running.length;
    btnEl.classList.toggle('active', running.length > 0);
    if (!openState) return;
    const finished = jobs.some((j) => j.status !== 'running');
    pop.replaceChildren(
      h('div', { class: 'pop-head' }, 'Downloads & tasks',
        finished ? h('button', { class: 'btn small ghost', onClick: () => api.clearJobs() }, 'Clear finished') : null),
      h('div', { class: 'pop-body' },
        jobs.length
          ? [...jobs].reverse().map((j) => {
              const pct = Math.round(j.progress * 100);
              return h('div', { class: `job ${j.status}` },
                h('div', { class: 'job-icon' }, icon(j.status === 'done' ? 'checkCircle' : j.status === 'running' ? KIND_ICON[j.kind] || 'download' : 'alert')),
                h('div', { style: { minWidth: 0 } },
                  h('div', { class: 'job-title ellipsis', title: j.title }, j.title),
                  h('div', { class: 'job-msg' }, j.message),
                  j.status === 'running' ? h('div', { class: 'progress' }, h('div', { style: { width: `${pct}%` } })) : null),
                j.status === 'running'
                  ? h('button', { class: 'icon-btn small', title: 'Cancel', onClick: () => api.cancelJob(j.id) }, icon('x'))
                  : j.resultPath
                    ? h('button', { class: 'icon-btn small', title: 'Show in folder', onClick: () => api.reveal(j.resultPath) }, icon('folderOpen'))
                    : h('span'));
            })
          : h('div', { class: 'pop-empty' }, 'Downloads and conversions show up here.')),
    );
  }

  function setOpen(v) {
    openState = v;
    pop.classList.toggle('hidden', !v);
    render();
  }

  function update(jobs) {
    for (const j of jobs) {
      const prev = known.get(j.id);
      if (prev === 'running' && j.status !== 'running') {
        if (j.status === 'done') {
          toast(j.kind === 'download' ? `Downloaded — ${j.message}` : j.message, {
            type: 'success',
            action: j.resultPath ? { label: 'Show', onClick: () => api.reveal(j.resultPath) } : undefined,
          });
        } else if (j.status === 'error') {
          toast(`${j.title}: ${j.message}`, { type: 'error' });
        }
      }
      known.set(j.id, j.status);
    }
    store.jobs = jobs;
    render();
  }

  btnEl.addEventListener('click', (e) => {
    e.stopPropagation();
    setOpen(!openState);
  });
  document.addEventListener('mousedown', (e) => {
    if (openState && !pop.contains(e.target) && !btnEl.contains(e.target)) setOpen(false);
  });
  on('open-jobs', () => setOpen(true));
  listen('jobs-updated', update);
  api.jobs().then(update).catch(() => {});
}
