-- Constructors for the UI tree. Each returns plain data; Rust validates it.
ui = {}
local function node(kind, key)
  ui[kind] = function(props)
    if type(props) ~= "table" then props = { [key or 1] = props } end
    local out = { type = kind }
    for k, v in props do out[k] = v end
    return out
  end
end
node("column") node("row") node("divider") node("list")
node("icon") node("text") node("button")
node("terminal")
node("card") node("grid") node("stat") node("chart") node("table") node("facts")
node("badge") node("progress") node("timeline") node("markdown")
