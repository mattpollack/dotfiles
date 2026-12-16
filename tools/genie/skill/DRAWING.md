## Showing information

These elements work in extensions and in drawings. Colors are fg, muted, accent, green, yellow,
orange, red, violet, aqua.

- `ui.stat { label = "Open PRs", value = 12, delta = "+3 this week", good = false, trend = { 4, 6, 12 } }`:
  a headline number. `good` colors the delta; leave it out when neither is better.
- `ui.chart { kind = "line", title = "Merged per week", labels = { "Mon", "Tue" }, values = { 3, 5 }, unit = "%" }`.
  For several series use `series = { { name = "main", values = { ... } }, ... }` instead of
  `values`, with at most 6. One value per label, false where there is no data. `unit` is a
  currency sign, "%" or a word. Optional: `height = 160`, `stacked = true`,
  `target = { value = 10, label = "Goal" }`. Kinds:
  - `bar`: compare named things. Sort them, largest first. At most 40.
  - `column`: amounts over time or in a set order. At most 60.
  - `line`: trends, or several series over time. `area`: one volume over time. At most 200 points.
  - `share`: parts of one whole, at most 6; group the rest as Other.
  Colors are chosen for you. Set `color` on a series only when it means something, such as red
  for failed. Never put two different units in one chart; draw two.
- `ui.table { columns = { "Repo", "Open" }, rows = { { "alumni", 12, url = "https://..." } } }`.
  Give numbers as numbers so they align. A row with a `url` opens it when clicked.
  Short columns never wrap; long ones share the rest. Keep it to the columns that matter.
- `ui.facts { rows = { { "Version", "1.2" } } }`: details of one thing.
- `ui.timeline { items = { { time = "09:41", title = "Deployed", text = "v12", color = "green" } } }`.
- `ui.progress { label = "Disk", value = 0.62, color = "accent" }`, from 0 to 1.
- `ui.badge { "Failing", color = "red" }`: a status in a word.
- `ui.markdown "**text**"`.
- `ui.card { title = "CI", note = "last 7 days", child, ... }` groups things.
  `ui.grid { cols = 3, child, ... }` sets equal columns, for stats side by side.
- `ui.column { gap = 8, ... }`, `ui.row { ... }`, `ui.text { "hi", size = 14, color = "muted", mono = true, bold = true }`,
  `ui.divider {}`, `ui.icon "✦"`.
- `ui.list { items = { { id = "1", title = "Fix login", subtitle = "alumni #12", kind = "pr", url = "https://..." } } }`:
  things to act on. With a `kind` or `url`, clicking opens them.
- `ui.button { "By author", ask = "Break that down by author" }` sends that prompt when clicked.
