import { ALARM, DEFAULTS, FILTERS, getSettings, prKey, saveSettings } from './shared.js';

// ---------------------------------------------------------------------------
// Lifecycle
// ---------------------------------------------------------------------------

chrome.runtime.onInstalled.addListener(async () => {
  await migrateSettings();
  await scheduleAndSync();
});
chrome.runtime.onStartup.addListener(() => scheduleAndSync());
chrome.alarms.onAlarm.addListener((alarm) => {
  if (alarm.name === ALARM) sync();
});

chrome.runtime.onMessage.addListener((msg, _sender, respond) => {
  if (msg?.type === 'sync') {
    sync().then(() => respond({ ok: true }), (e) => respond({ ok: false, error: String(e) }));
    return true;
  }
  if (msg?.type === 'reschedule') {
    scheduleAndSync().then(() => respond({ ok: true }));
    return true;
  }
});

// Add folders introduced in later versions to settings saved by earlier ones.
async function migrateSettings() {
  const { settings } = await chrome.storage.local.get('settings');
  if (!settings?.folders) return;
  const have = new Set(settings.folders.map((f) => f.id));
  const missing = DEFAULTS.folders.filter((f) => !have.has(f.id));
  if (!missing.length) return;
  await saveSettings({ ...settings, folders: [...settings.folders, ...missing] });
}

async function scheduleAndSync() {
  const { intervalMinutes } = await getSettings();
  await chrome.alarms.clear(ALARM);
  chrome.alarms.create(ALARM, { periodInMinutes: Math.max(0.5, Number(intervalMinutes) || 2) });
  await sync();
}

// ---------------------------------------------------------------------------
// Session state
//   managed:   tabId -> { key, updatedAt, folderId }   tabs we created
//   groups:    folderId -> groupId
//   dismissed: key -> updatedAt   user closed it; re-add once the PR changes
//   pendingDiscard: [tabId]       discard once the page finishes loading
// ---------------------------------------------------------------------------

async function getState() {
  const s = await chrome.storage.session.get(['managed', 'groups', 'dismissed', 'pendingDiscard']);
  return {
    managed: s.managed || {},
    groups: s.groups || {},
    dismissed: s.dismissed || {},
    pendingDiscard: s.pendingDiscard || [],
  };
}

async function setState(patch) {
  await chrome.storage.session.set(patch);
}

// Tabs we are removing ourselves during a sync; onRemoved must not treat
// these as user dismissals. In-memory is fine: it only matters within one sync.
const removingByUs = new Set();

chrome.tabs.onRemoved.addListener(async (tabId, { isWindowClosing }) => {
  if (removingByUs.has(tabId)) {
    removingByUs.delete(tabId);
    return;
  }
  const { managed, dismissed } = await getState();
  const entry = managed[tabId];
  if (!entry) return;
  delete managed[tabId];
  if (!isWindowClosing) dismissed[entry.key] = entry.updatedAt;
  await setState({ managed, dismissed });
});

chrome.tabs.onUpdated.addListener(async (tabId, info) => {
  if (info.status !== 'complete') return;
  const { pendingDiscard } = await getState();
  if (!pendingDiscard.includes(tabId)) return;
  await setState({ pendingDiscard: pendingDiscard.filter((id) => id !== tabId) });
  try {
    const tab = await chrome.tabs.get(tabId);
    if (!tab.active) await chrome.tabs.discard(tabId);
  } catch {
    /* tab gone */
  }
});

// ---------------------------------------------------------------------------
// GitHub
// ---------------------------------------------------------------------------

const SEARCH_QUERY = `
  query ($q: String!) {
    viewer { login }
    search(query: $q, type: ISSUE, first: 50) {
      nodes {
        ... on PullRequest {
          title
          url
          number
          updatedAt
          isDraft
          repository { nameWithOwner }
          latestOpinionatedReviews(first: 100) {
            nodes { state author { login } }
          }
        }
      }
    }
  }
`;

// Runs one GitHub search via GraphQL. Alongside the usual PR fields this
// returns each reviewer's latest APPROVED / CHANGES_REQUESTED review, which the
// client-side folder filters need (the search syntax has no "approved by me").
async function searchPRs(token, query) {
  const res = await fetch('https://api.github.com/graphql', {
    method: 'POST',
    headers: {
      Authorization: `Bearer ${token}`,
      'Content-Type': 'application/json',
    },
    body: JSON.stringify({ query: SEARCH_QUERY, variables: { q: `${query} sort:updated-desc` } }),
  });
  if (!res.ok) {
    const body = await res.text().catch(() => '');
    throw new Error(`GitHub ${res.status}: ${body.slice(0, 200)}`);
  }
  const { data, errors } = await res.json();
  if (errors?.length) throw new Error(`GitHub: ${errors.map((e) => e.message).join('; ').slice(0, 300)}`);

  const me = data.viewer.login;
  const prs = data.search.nodes
    .filter((n) => n && n.url)
    .map((n) => ({
      key: prKey(n.url),
      url: n.url,
      title: n.title,
      number: n.number,
      repo: n.repository.nameWithOwner,
      updatedAt: n.updatedAt,
      draft: Boolean(n.isDraft),
      opinions: n.latestOpinionatedReviews.nodes.map((r) => ({
        state: r.state,
        author: r.author?.login,
      })),
    }));
  return { me, prs };
}

// ---------------------------------------------------------------------------
// Sync
// ---------------------------------------------------------------------------

let syncing = null;

function sync() {
  if (!syncing) syncing = doSync().finally(() => (syncing = null));
  return syncing;
}

async function doSync() {
  const settings = await getSettings();
  if (!settings.token) {
    await setBadge('!', '#999');
    await chrome.storage.local.set({ lastError: 'No GitHub token set. Open the options page.' });
    return;
  }

  const state = await getState();
  const seen = new Set();
  const results = {};
  let total = 0;

  try {
    for (const folder of settings.folders) {
      const { me, prs: found } = await searchPRs(settings.token, folder.query);
      const filter = FILTERS[folder.filter] || FILTERS.none;
      const prs = found.filter((pr) => {
        if (!pr.key || seen.has(pr.key) || !filter.test(pr, me)) return false;
        seen.add(pr.key);
        return true;
      });
      results[folder.id] = prs;
      total += prs.length;
      await syncFolder(folder, prs, settings, state);
    }
  } catch (e) {
    await setBadge('ERR', '#c0392b');
    await chrome.storage.local.set({ lastError: String(e.message || e) });
    await setState(state);
    throw e;
  }

  await arrangeGroups(settings, state);
  await setState(state);
  await setBadge(total ? String(total) : '', '#2d6cdf');
  await chrome.storage.local.set({ lastResult: results, lastSync: Date.now(), lastError: null });
}

async function syncFolder(folder, prs, settings, state) {
  const wanted = new Map(prs.map((pr) => [pr.key, pr]));

  // Resolve (or adopt) the tab group for this folder.
  let group = await resolveGroup(folder, state);
  let groupTabs = group ? await chrome.tabs.query({ groupId: group.id }) : [];

  // Drop managed entries whose tabs no longer exist.
  const liveIds = new Set((await chrome.tabs.query({})).map((t) => t.id));
  for (const id of Object.keys(state.managed)) {
    if (!liveIds.has(Number(id))) delete state.managed[id];
  }

  // Which PRs are already represented in the group?
  const present = new Map(); // key -> tab
  for (const tab of groupTabs) {
    const key = state.managed[tab.id]?.key ?? prKey(tab.url || tab.pendingUrl);
    if (key && !present.has(key)) present.set(key, tab);
  }

  // Remove tabs for PRs that dropped out of the query.
  for (const [key, tab] of present) {
    if (wanted.has(key)) continue;
    if (!prKey(tab.url || tab.pendingUrl) && !state.managed[tab.id]) continue; // not ours
    if (tab.active) continue; // don't yank the tab the user is reading
    removingByUs.add(tab.id);
    delete state.managed[tab.id];
    try {
      await chrome.tabs.remove(tab.id);
    } catch {
      removingByUs.delete(tab.id);
    }
    present.delete(key);
  }

  // Refresh updatedAt on tabs we already manage, and clear stale dismissals.
  for (const [key, pr] of wanted) {
    const tab = present.get(key);
    if (tab && state.managed[tab.id]) state.managed[tab.id].updatedAt = pr.updatedAt;
    if (state.dismissed[key] && state.dismissed[key] !== pr.updatedAt) delete state.dismissed[key];
  }

  // Create tabs for new PRs. Re-read dismissals: the user may have closed a
  // tab while this sync was in flight.
  Object.assign(state.dismissed, (await chrome.storage.session.get('dismissed')).dismissed || {});
  const toCreate = prs.filter((pr) => !present.has(pr.key) && !state.dismissed[pr.key]);
  if (toCreate.length === 0) {
    if (group) await applyGroupStyle(group.id, folder, settings, false);
    return;
  }

  const windowId = group ? group.windowId : await pickWindow();
  const newIds = [];
  for (const pr of toCreate) {
    const tab = await chrome.tabs.create({ windowId, url: pr.url, active: false });
    newIds.push(tab.id);
    state.managed[tab.id] = { key: pr.key, updatedAt: pr.updatedAt, folderId: folder.id };
  }

  if (group) {
    await chrome.tabs.group({ tabIds: newIds, groupId: group.id });
  } else {
    const groupId = await chrome.tabs.group({ tabIds: newIds, createProperties: { windowId } });
    state.groups[folder.id] = groupId;
    group = { id: groupId, windowId };
  }
  await applyGroupStyle(group.id, folder, settings, true);

  if (settings.discardAfterLoad) {
    state.pendingDiscard = [...new Set([...state.pendingDiscard, ...newIds])];
    await setState({ pendingDiscard: state.pendingDiscard });
  }
}

// Keep folders in settings order at the top of the tab strip, in one window.
// Pinned tabs always come first in Chrome, so the first group goes right after them.
async function arrangeGroups(settings, state) {
  const groups = [];
  for (const folder of settings.folders) {
    const id = state.groups[folder.id];
    if (id == null) continue;
    try {
      groups.push(await chrome.tabGroups.get(id));
    } catch {
      delete state.groups[folder.id];
    }
  }
  if (!groups.length) return;

  const windowId = groups[0].windowId;
  const pinned = await chrome.tabs.query({ windowId, pinned: true });
  let index = pinned.length;

  // Processing top-down means each move is leftward or a no-op, which keeps
  // Chrome's move-index semantics unambiguous.
  for (const g of groups) {
    const tabs = await chrome.tabs.query({ groupId: g.id });
    if (!tabs.length) continue;
    const start = Math.min(...tabs.map((t) => t.index));
    if (g.windowId !== windowId || start !== index) {
      try {
        await chrome.tabGroups.move(g.id, { windowId, index });
      } catch (e) {
        // Typically "tabs cannot be edited right now (user may be dragging a tab)";
        // the next sync will retry.
        console.warn('tabGroups.move failed', folder(g), e.message);
      }
    }
    index += tabs.length;
  }

  function folder(g) {
    return g.title || g.id;
  }
}

async function resolveGroup(folder, state) {
  const id = state.groups[folder.id];
  if (id != null) {
    try {
      return await chrome.tabGroups.get(id);
    } catch {
      delete state.groups[folder.id];
    }
  }
  // Adopt an existing group with the same title (e.g. after browser restart).
  const matches = await chrome.tabGroups.query({ title: folder.title });
  if (matches.length) {
    state.groups[folder.id] = matches[0].id;
    return matches[0];
  }
  return null;
}

async function applyGroupStyle(groupId, folder, settings, isNew) {
  const props = { title: folder.title, color: folder.color };
  if (isNew && settings.collapsed) props.collapsed = true;
  try {
    await chrome.tabGroups.update(groupId, props);
  } catch {
    /* group vanished */
  }
}

async function pickWindow() {
  try {
    const win = await chrome.windows.getLastFocused({ windowTypes: ['normal'] });
    if (win?.id != null) return win.id;
  } catch {
    /* fall through */
  }
  const wins = await chrome.windows.getAll({ windowTypes: ['normal'] });
  if (wins.length) return wins[0].id;
  const created = await chrome.windows.create({ focused: false });
  return created.id;
}

async function setBadge(text, color) {
  await chrome.action.setBadgeText({ text });
  await chrome.action.setBadgeBackgroundColor({ color });
}
