-- Window and layer rules. https://wiki.hyprland.org/Configuring/Window-Rules/

local rules = {}

--- windowrule = RULE, match:PROP REGEX
local function windowrule(rule, prop, pattern)
  rules[#rules + 1] = { "windowrule", ("%s, match:%s %s"):format(rule, prop, pattern) }
end

--- layerrule = RULE, match:namespace REGEX
local function layerrule(rule, pattern)
  rules[#rules + 1] = { "layerrule", ("%s, match:namespace %s"):format(rule, pattern) }
end

local function exact(name)
  return ("^(%s)$"):format(name)
end

--- Apply several rules to one window at once.
local function rulesFor(prop, pattern, applied)
  for _, rule in ipairs(applied) do
    windowrule(rule, prop, pattern)
  end
end

-- Picture-in-Picture windows: floating, pinned, aspect-locked
rulesFor("title", exact("Picture-in-Picture"), {
  "float on",
  "pin on",
  "keep_aspect_ratio on",
})

-- Floating windows
local floatClasses = {
  "pavucontrol",
  "org.pulseaudio.pavucontrol",
  "nm-connection-editor",
  "blueman-manager",
  "1password",
  "com.1password.1Password",
}
for _, class in ipairs(floatClasses) do
  windowrule("float on", "class", exact(class))
end

-- File picker dialogs
local floatTitles = { "Open File", "Save File", "Open Folder" }
for _, title in ipairs(floatTitles) do
  windowrule("float on", "title", exact(title))
end

-- Optional extras, uncomment to enable:
-- windowrule("opacity 0.9 0.7", "class", exact("wezterm"))
-- windowrule("workspace 2", "class", exact("firefox"))

return rules
