const $ = (id) => document.getElementById(id);
const input = $('q');
const list = $('results');
const starter = $('starter');
const prompt = $('prompt');
const PALETTE_URL = chrome.runtime.getURL('palette.html');

let self = null; // the tab this palette lives in
let items = [];
let selected = 0;
let seq = 0;
let debounce = null;

// ---------------------------------------------------------------------------
// Commands (prefix the query with ">" to search only these)
// ---------------------------------------------------------------------------

const COMMANDS = [
  { title: 'New window', run: () => chrome.windows.create({}) },
  { title: 'Reopen closed tab', run: () => chrome.sessions.restore() },
  {
    title: 'Close other tabs in this window',
    run: async () => {
      const tabs = await chrome.tabs.query({ windowId: self.windowId });
      await chrome.tabs.remove(tabs.filter((t) => t.id !== self.id && !t.pinned).map((t) => t.id));
    },
  },
  {
    title: 'Close tabs to the right',
    run: async () => {
      const tabs = await chrome.tabs.query({ windowId: self.windowId });
      await chrome.tabs.remove(tabs.filter((t) => t.index > self.index && !t.pinned).map((t) => t.id));
    },
  },
  {
    title: 'Clear: close ungrouped, unpinned tabs',
    run: async () => {
      const tabs = await chrome.tabs.query({ windowId: self.windowId });
      const loose = tabs.filter((t) => t.id !== self.id && !t.pinned && t.groupId === -1);
      await chrome.tabs.remove(loose.map((t) => t.id));
    },
  },
  {
    title: 'Collapse all tab groups',
    run: async () => {
      const groups = await chrome.tabGroups.query({ windowId: self.windowId });
      await Promise.all(groups.map((g) => chrome.tabGroups.update(g.id, { collapsed: true })));
    },
  },
  { title: 'Bookmarks', url: 'chrome://bookmarks' },
  { title: 'History', url: 'chrome://history' },
  { title: 'Downloads', url: 'chrome://downloads' },
  { title: 'Extensions', url: 'chrome://extensions' },
  { title: 'Keyboard shortcuts', url: 'chrome://extensions/shortcuts' },
  { title: 'Settings', url: 'chrome://settings' },
];

// ---------------------------------------------------------------------------
// Search
// ---------------------------------------------------------------------------

const URL_RE = /^(https?:\/\/\S+|localhost(:\d+)?(\/\S*)?|[\w-]+(\.[\w-]+)+(:\d+)?(\/\S*)?)$/i;

function tokens(q) {
  return q.toLowerCase().split(/\s+/).filter(Boolean);
}

function score(toks, title = '', url = '', base = 0) {
  const t = title.toLowerCase();
  const u = url.toLowerCase();
  const hay = `${t} ${u}`;
  if (!toks.every((tok) => hay.includes(tok))) return -1;
  let s = base;
  const joined = toks.join(' ');
  if (t.startsWith(joined)) s += 12;
  else if (t.includes(joined)) s += 6;
  let host = '';
  try {
    host = new URL(url).hostname.replace(/^www\./, '');
  } catch {
    /* not a url */
  }
  if (host && toks.some((tok) => host.startsWith(tok))) s += 8;
  return s;
}

function goItem(q) {
  if (URL_RE.test(q)) {
    const url = /^https?:\/\//i.test(q) ? q : `https://${q}`;
    return { kind: 'go', title: `Open ${q}`, sub: url, url, score: 1000 };
  }
  return { kind: 'go', title: `Search for “${q}”`, sub: 'default search engine', search: q, score: 1000 };
}

async function search(raw) {
  const my = ++seq;
  const cmdMode = raw.startsWith('>');
  const q = (cmdMode ? raw.slice(1) : raw).trim();
  prompt.classList.toggle('cmd', cmdMode);

  if (!q && cmdMode) {
    render(COMMANDS.map((c) => ({ kind: 'command', title: c.title, sub: c.url || '', command: c, score: 0 })));
    return;
  }
  const toks = tokens(q);

  if (cmdMode) {
    render(
      COMMANDS.map((c) => ({ kind: 'command', title: c.title, sub: c.url || '', command: c, score: score(toks, c.title, c.url, 0) }))
        .filter((i) => i.score >= 0)
        .sort((a, b) => b.score - a.score),
    );
    return;
  }

  const [tabs, bookmarks, history, closed] = await Promise.all([
    chrome.tabs.query({}),
    chrome.bookmarks.search(q),
    chrome.history.search({ text: q, maxResults: 40, startTime: Date.now() - 90 * 864e5 }),
    chrome.sessions.getRecentlyClosed({ maxResults: 25 }),
  ]);
  if (my !== seq) return;

  const out = [goItem(q)];
  const seen = new Set();
  const add = (item) => {
    if (item.score < 0) return;
    const key = item.url?.replace(/\/$/, '');
    if (key && seen.has(key)) return;
    if (key) seen.add(key);
    out.push(item);
  };

  for (const t of tabs) {
    if (t.id === self?.id || t.url === PALETTE_URL) continue;
    add({ kind: 'tab', title: t.title || t.url, sub: t.url, url: t.url, tab: t, score: score(toks, t.title, t.url, 40) });
  }
  for (const b of bookmarks) {
    if (!b.url) continue;
    add({ kind: 'bookmark', title: b.title || b.url, sub: b.url, url: b.url, score: score(toks, b.title, b.url, 25) });
  }
  for (const e of closed) {
    const t = e.tab;
    if (!t?.url || t.url === PALETTE_URL) continue;
    add({ kind: 'closed', title: t.title || t.url, sub: t.url, url: t.url, session: e, score: score(toks, t.title, t.url, 18) });
  }
  for (const h of history) {
    add({
      kind: 'history', title: h.title || h.url, sub: h.url, url: h.url,
      score: score(toks, h.title, h.url, 8 + Math.min(h.visitCount || 0, 10)),
    });
  }
  for (const c of COMMANDS) {
    const s = score(toks, c.title, '', 10);
    if (s >= 0) out.push({ kind: 'command', title: c.title, sub: c.url || '', command: c, score: s });
  }

  out.sort((a, b) => b.score - a.score);
  render(out.slice(0, 12));
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

const GLYPH = { go: '→', command: '›', closed: '↺' };

function favicon(url) {
  return chrome.runtime.getURL(`/_favicon/?pageUrl=${encodeURIComponent(url)}&size=32`);
}

function render(next) {
  items = next;
  selected = 0;
  list.replaceChildren(
    ...items.map((item, i) => {
      const li = document.createElement('li');
      li.setAttribute('role', 'option');
      li.setAttribute('aria-selected', String(i === selected));
      const glyph = Object.assign(document.createElement('span'), { className: 'glyph', textContent: GLYPH[item.kind] || '·' });
      let icon = glyph;
      if (item.url && !GLYPH[item.kind]) {
        icon = Object.assign(document.createElement('img'), { src: favicon(item.url), alt: '' });
        icon.onerror = () => icon.replaceWith(glyph);
      }
      const text = document.createElement('div');
      text.className = 'text';
      text.innerHTML = '<div class="title"></div><div class="sub"></div>';
      text.querySelector('.title').textContent = item.title;
      text.querySelector('.sub').textContent = item.sub || '';
      const kind = document.createElement('span');
      kind.className = `kind ${item.kind}`;
      kind.textContent = item.kind;
      li.append(icon, text, kind);
      li.addEventListener('mousemove', () => select(i));
      li.addEventListener('click', (e) => activate(i, e.metaKey || e.ctrlKey));
      return li;
    }),
  );
}

function select(i) {
  if (!items.length) return;
  selected = (i + items.length) % items.length;
  [...list.children].forEach((li, j) => li.setAttribute('aria-selected', String(j === selected)));
  list.children[selected]?.scrollIntoView({ block: 'nearest' });
}

// ---------------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------------

async function open(url, newTab) {
  if (newTab) await chrome.tabs.create({ url, active: false });
  else await chrome.tabs.update(self.id, { url });
}

async function closeSelf() {
  const tabs = await chrome.tabs.query({ windowId: self.windowId });
  if (tabs.length > 1) await chrome.tabs.remove(self.id);
}

async function activate(i, newTab = false) {
  const item = items[i];
  if (!item) return;
  switch (item.kind) {
    case 'go':
      if (item.search) await chrome.search.query({ text: item.search, disposition: newTab ? 'NEW_TAB' : 'CURRENT_TAB' });
      else await open(item.url, newTab);
      break;
    case 'tab':
      if (newTab) {
        await open(item.url, true);
        break;
      }
      await chrome.tabs.update(item.tab.id, { active: true });
      await chrome.windows.update(item.tab.windowId, { focused: true });
      await closeSelf();
      break;
    case 'closed':
      await chrome.sessions.restore(item.session.tab.sessionId);
      await closeSelf();
      break;
    case 'command':
      if (item.command.url) await open(item.command.url, newTab);
      else await item.command.run();
      input.value = '';
      onInput();
      break;
    default:
      await open(item.url, newTab);
  }
}

// ---------------------------------------------------------------------------
// Starter content (empty query)
// ---------------------------------------------------------------------------

async function renderStarter() {
  const [sites, closed] = await Promise.all([
    chrome.topSites.get().catch(() => []),
    chrome.sessions.getRecentlyClosed({ maxResults: 6 }).catch(() => []),
  ]);

  $('topsites').replaceChildren(
    ...sites.slice(0, 8).map((s) => {
      const a = document.createElement('a');
      a.href = s.url;
      a.innerHTML = '<img alt=""><span></span>';
      a.querySelector('img').src = favicon(s.url);
      a.querySelector('span').textContent = s.title || new URL(s.url).hostname;
      return a;
    }),
  );

  const entries = closed.filter((e) => e.tab?.url && e.tab.url !== PALETTE_URL);
  $('closed').replaceChildren(
    ...(entries.length
      ? entries.map((e) => {
          const li = document.createElement('li');
          li.innerHTML = '<img alt=""><span></span>';
          li.querySelector('img').src = favicon(e.tab.url);
          li.querySelector('span').textContent = e.tab.title || e.tab.url;
          li.addEventListener('click', async () => {
            await chrome.sessions.restore(e.tab.sessionId);
            await closeSelf();
          });
          return li;
        })
      : [Object.assign(document.createElement('li'), { className: 'empty', textContent: 'Nothing closed recently.' })]),
  );
}

// ---------------------------------------------------------------------------
// Input handling
// ---------------------------------------------------------------------------

function onInput() {
  const v = input.value;
  clearTimeout(debounce);
  if (!v) {
    seq++;
    render([]);
    prompt.classList.remove('cmd');
    starter.classList.remove('hidden');
    return;
  }
  starter.classList.add('hidden');
  debounce = setTimeout(() => search(v), 40);
}

input.addEventListener('input', onInput);
input.addEventListener('keydown', (e) => {
  if (e.key === 'ArrowDown' || (e.ctrlKey && e.key === 'n')) {
    e.preventDefault();
    select(selected + 1);
  } else if (e.key === 'ArrowUp' || (e.ctrlKey && e.key === 'p')) {
    e.preventDefault();
    select(selected - 1);
  } else if (e.key === 'Enter') {
    e.preventDefault();
    if (items.length) activate(selected, e.metaKey || e.ctrlKey);
    else if (input.value.trim()) {
      items = [goItem(input.value.trim())];
      activate(0, e.metaKey || e.ctrlKey);
    }
  } else if (e.key === 'Escape') {
    e.preventDefault();
    if (input.value) {
      input.value = '';
      onInput();
    } else {
      closeSelf();
    }
  }
});

// Keep focus in the input: any typing anywhere lands there.
document.addEventListener('keydown', (e) => {
  if (e.target !== input && !e.metaKey && !e.ctrlKey && e.key.length === 1) input.focus();
});
window.addEventListener('focus', () => input.focus());

(async function init() {
  self = await chrome.tabs.getCurrent();
  input.focus();
  renderStarter();
})();
