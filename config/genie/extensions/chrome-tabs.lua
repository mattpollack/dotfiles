-- Puts open Chrome tabs in search; enter switches to the tab instead of opening a new one.
local OSASCRIPT = "/usr/bin/osascript"

-- Checks running() first, since asking for windows would launch Chrome.
-- Incognito windows are left out on purpose.
local LIST = [[
function run() {
  const chrome = Application("Google Chrome");
  const out = [];
  if (!chrome.running()) return "[]";
  for (const w of chrome.windows()) {
    if (w.mode() === "incognito") continue;
    const ids = w.tabs.id(), titles = w.tabs.title(), urls = w.tabs.url();
    ids.forEach((id, i) => out.push({ id: String(id), title: titles[i] || "", url: urls[i] || "" }));
  }
  return JSON.stringify(out);
}]]

local SWITCH = [[
function run(argv) {
  const chrome = Application("Google Chrome");
  if (!chrome.running()) return "missing";
  for (const w of chrome.windows()) {
    const at = w.tabs.id().map(String).indexOf(argv[0]);
    if (at < 0) continue;
    w.activeTabIndex = at + 1;
    if (w.minimized()) w.minimized = false;
    w.index = 1;
    chrome.activate();
    return "ok";
  }
  return "missing";
}]]

local function load(state)
  genie.run({ OSASCRIPT, "-l", "JavaScript", "-e", LIST }, function(state, r)
    if not r.ok then
      state.tabs = {}
      return
    end
    local ok, tabs = pcall(genie.json, r.stdout)
    state.tabs = ok and tabs or {}
  end, { latest = "tabs" })
end

local function switch(state, item)
  genie.run({ OSASCRIPT, "-l", "JavaScript", "-e", SWITCH, item.id }, function(state, r)
    if not r.ok then
      genie.notify("Could not switch tab: " .. (string.match(r.stderr or "", "[^\n]+") or "Chrome refused"))
    elseif not string.find(r.stdout, "ok", 1, true) then
      genie.notify("That tab is no longer open")
      load(state)
    else
      genie.hide()
    end
  end)
end

return {
  title = "Chrome tabs",
  state = { tabs = {} },
  on = { shown = load },
  watch = { every = 60, run = load },
  source = {
    items = function(state)
      local items = {}
      for _, tab in state.tabs do
        table.insert(items, {
          id = tab.id,
          kind = "chrome-tab",
          title = tab.title ~= "" and tab.title or tab.url,
          subtitle = (string.gsub(tab.url, "^https?://", "")),
          url = tab.url,
          icon = "/Applications/Google Chrome.app",
          accessory = "Tab",
          action = "switch",
        })
      end
      return items
    end,
  },
  actions = {
    { name = "switch", title = "Switch to tab", kinds = { "chrome-tab" }, run = switch },
    { name = "copy-link", title = "Copy tab link", key = "cmd-shift-c", kinds = { "chrome-tab" },
      run = function(_, item) genie.copy(item.url) end },
  },
}
