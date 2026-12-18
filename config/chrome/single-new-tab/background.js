// Chrome always creates a tab when you press ⌘T; the omnibox belongs to a tab,
// so creation can't be deferred until an address is typed. The next best thing:
// if the window already has an empty New Tab page, switch to it and close the
// duplicate. Switching to an NTP focuses the omnibox, so typing just works.

const NTP_URLS = new Set([
  'chrome://newtab/',
  'chrome://new-tab-page/',
  'chrome://new-tab-page-third-party/',
  'about:newtab',
  'about:blank',
]);

// Also treats the Command Bar extension's palette as an empty new tab.
const EXT_NTP_RE = /^chrome-extension:\/\/[a-z]+\/(newtab|palette)\.html/;

function isEmptyNewTab(tab) {
  const url = tab.pendingUrl || tab.url || '';
  return NTP_URLS.has(url) || url === '' || EXT_NTP_RE.test(url);
}

chrome.tabs.onCreated.addListener(async (tab) => {
  if (!isEmptyNewTab(tab)) return;

  const siblings = await chrome.tabs.query({ windowId: tab.windowId });
  const existing = siblings.find((t) => t.id !== tab.id && isEmptyNewTab(t) && !t.pinned);
  if (!existing) return;

  try {
    await chrome.tabs.update(existing.id, { active: true });
    await chrome.tabs.remove(tab.id);
  } catch (e) {
    // Tab vanished or is mid-drag; nothing to do.
    console.debug('single-new-tab: skipped', e.message);
  }
});
