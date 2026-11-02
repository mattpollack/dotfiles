import { getSettings, prKey } from './shared.js';

const $ = (id) => document.getElementById(id);

async function render() {
  const settings = await getSettings();
  const { lastResult = {}, lastSync, lastError } = await chrome.storage.local.get([
    'lastResult', 'lastSync', 'lastError',
  ]);

  $('meta').textContent = lastSync ? `synced ${relative(lastSync)}` : 'never synced';
  $('error').hidden = !lastError;
  $('error').textContent = lastError || '';

  const root = $('folders');
  root.replaceChildren();
  for (const folder of settings.folders) {
    const prs = lastResult[folder.id] || [];
    const h = document.createElement('h2');
    h.textContent = `${folder.title} · ${prs.length}`;
    root.append(h);
    if (!prs.length) {
      const p = document.createElement('div');
      p.className = 'empty';
      p.textContent = 'Nothing here.';
      root.append(p);
      continue;
    }
    const ul = document.createElement('ul');
    for (const pr of prs) {
      const li = document.createElement('li');
      const a = document.createElement('a');
      a.href = pr.url;
      a.className = pr.draft ? 'draft' : '';
      a.innerHTML = `<span class="title"></span><span class="repo"></span>`;
      a.querySelector('.title').textContent = (pr.draft ? '[draft] ' : '') + pr.title;
      a.querySelector('.repo').textContent = `${pr.repo}#${pr.number}`;
      a.addEventListener('click', (e) => {
        e.preventDefault();
        focusPR(pr);
      });
      li.append(a);
      ul.append(li);
    }
    root.append(ul);
  }
}

async function focusPR(pr) {
  const tabs = await chrome.tabs.query({ url: 'https://github.com/*/pull/*' });
  const tab = tabs.find((t) => prKey(t.url || t.pendingUrl) === pr.key);
  if (tab) {
    await chrome.tabs.update(tab.id, { active: true });
    await chrome.windows.update(tab.windowId, { focused: true });
  } else {
    await chrome.tabs.create({ url: pr.url });
  }
  window.close();
}

function relative(ts) {
  const s = Math.round((Date.now() - ts) / 1000);
  if (s < 60) return `${s}s ago`;
  if (s < 3600) return `${Math.round(s / 60)}m ago`;
  return `${Math.round(s / 3600)}h ago`;
}

$('sync').addEventListener('click', async () => {
  $('sync').disabled = true;
  $('sync').textContent = 'Syncing…';
  await chrome.runtime.sendMessage({ type: 'sync' }).catch(() => {});
  $('sync').disabled = false;
  $('sync').textContent = 'Sync now';
  render();
});
$('options').addEventListener('click', () => chrome.runtime.openOptionsPage());

chrome.storage.onChanged.addListener(render);
render();
