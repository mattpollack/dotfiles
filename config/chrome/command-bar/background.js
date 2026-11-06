const PALETTE = chrome.runtime.getURL('palette.html');

// Alt+Space (configurable at chrome://extensions/shortcuts): focus an existing
// palette tab in this window, or open one next to the current tab.
chrome.commands.onCommand.addListener(async (command) => {
  if (command !== 'open-palette') return;
  const [active] = await chrome.tabs.query({ active: true, lastFocusedWindow: true });
  const windowId = active?.windowId;
  const existing = (await chrome.tabs.query({ windowId, url: PALETTE }))[0];
  if (existing) {
    await chrome.tabs.update(existing.id, { active: true });
    return;
  }
  await chrome.tabs.create({ windowId, url: PALETTE, index: active ? active.index + 1 : undefined, active: true });
});
