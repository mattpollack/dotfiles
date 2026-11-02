import { COLORS, DEFAULTS, getSettings, saveSettings } from './shared.js';

const $ = (id) => document.getElementById(id);

function folderRow(folder = {}) {
  const row = document.createElement('div');
  row.className = 'row';
  row.dataset.id = folder.id || `f${Date.now()}${Math.random().toString(36).slice(2, 6)}`;

  const title = document.createElement('input');
  title.type = 'text';
  title.placeholder = 'Title';
  title.value = folder.title || '';
  title.className = 'title';

  const color = document.createElement('select');
  color.className = 'color';
  for (const c of COLORS) {
    const o = document.createElement('option');
    o.value = c;
    o.textContent = c;
    o.selected = c === (folder.color || 'grey');
    color.append(o);
  }

  const query = document.createElement('input');
  query.type = 'text';
  query.placeholder = 'is:open is:pr …';
  query.value = folder.query || '';
  query.className = 'query';

  const remove = document.createElement('button');
  remove.textContent = '✕';
  remove.title = 'Remove folder';
  remove.addEventListener('click', () => row.remove());

  row.append(title, color, query, remove);
  return row;
}

async function load() {
  const s = await getSettings();
  $('token').value = s.token;
  $('interval').value = s.intervalMinutes;
  $('collapsed').checked = s.collapsed;
  $('discard').checked = s.discardAfterLoad;
  $('folders').replaceChildren(...s.folders.map(folderRow));
}

async function save() {
  const folders = [...$('folders').querySelectorAll('.row')]
    .map((row) => ({
      id: row.dataset.id,
      title: row.querySelector('.title').value.trim(),
      color: row.querySelector('.color').value,
      query: row.querySelector('.query').value.trim(),
    }))
    .filter((f) => f.title && f.query);

  await saveSettings({
    token: $('token').value.trim(),
    intervalMinutes: Math.max(0.5, Number($('interval').value) || DEFAULTS.intervalMinutes),
    collapsed: $('collapsed').checked,
    discardAfterLoad: $('discard').checked,
    folders,
  });
  $('status').textContent = 'Saved, syncing…';
  await chrome.runtime.sendMessage({ type: 'reschedule' }).catch(() => {});
  const { lastError } = await chrome.storage.local.get('lastError');
  $('status').textContent = lastError ? `Error: ${lastError}` : 'Saved and synced.';
}

$('add').addEventListener('click', () => $('folders').append(folderRow()));
$('save').addEventListener('click', save);
load();
