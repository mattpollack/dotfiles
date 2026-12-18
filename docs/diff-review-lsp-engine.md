# Diff Review LSP Engine — Design Plan

A library that powers **code review over a synthetic diff surface** while
providing **full LSP semantics on both sides of the diff** (base *and* head).
Standalone and tool-agnostic: it owns the *semantics and plumbing*, never the
UI. A host editor plugin supplies the diff, the layout, and the key bindings.

> Working name: `dlsp` (diff-LSP). Neovim-first, but §21 discusses an
> editor-agnostic daemon variant.

---

## 0. Thesis

An LSP server analyzes **whole files inside a project**, not diff hunks, and
keys documents by **URI** (one version of a path at a time). To get LSP on both
sides of a diff we therefore:

1. **Materialize each side as a real, server-tracked document** ("shadow
   document") — head from the working copy or a head worktree, base from a base
   worktree.
2. Keep a **bidirectional position map** between the synthetic view and those
   shadow documents.
3. **Route** every LSP action from a view position to the correct shadow +
   position, run it against the real server, and map results back into the view
   (or present them out-of-band).

The synthetic buffer stays a pure *lens*; the server never sees it.

---

## 1. Goals / Non-goals

**Goals**
- Both-sides read-only LSP: hover, definition/decl/type/impl, references,
  document highlight, document/workspace symbols, **diagnostics**, signature
  help, semantic tokens / inlay hints (optional).
- **Presentation-agnostic**: host owns rendering; engine returns normalized data
  + view-mapped positions.
- **Lazy & tiered**: nothing indexes on open; cost is opt-in per action/side.
- **Reuse the host's LSP configuration** — do not reimplement a client or ship
  server definitions.
- **Language-agnostic** (it's just standard LSP per language, per root).
- **No forced full clone/index up front**; degrade gracefully.

**Non-goals (initially)**
- Reimplementing an LSP client (reuse `vim.lsp`).
- Owning the diff UI or the "review journey."
- A general mutating-edit workflow (rename/quickfix are a guarded later tier).
- Acquiring the diff itself (pluggable provider; see §14).

---

## 2. Glossary

| Term | Meaning |
|---|---|
| **View** | The synthetic buffer the reviewer looks at (reordered hunks, injected content). |
| **Source** | The real file content of one side. |
| **Side** | `base` (old) or `head` (new). |
| **Shadow document** | A real, LSP-tracked buffer/file holding a source (per side, per path). |
| **Position map** | Forward (view→source) + reverse (source→view) row/col mapping. |
| **Resolver** | Host-pluggable function: `(side, path) → shadow document`. |
| **Region** | A contiguous run of view rows belonging to one file+hunk. |
| **Anchor** | A host concept (e.g. a "stop"/section) a hunk belongs to; optional. |

---

## 3. Architecture

```
                         ┌────────────────────────────────────────┐
   host (editor plugin)  │  view buffer + layout + keymaps         │
                         └───────────────┬────────────────────────┘
                                         │ register_view(map, resolvers, present)
                                         │ action(view, kind, {row,col,side?})
                         ┌───────────────▼────────────────────────┐
                         │                ENGINE                    │
                         │  ┌──────────────┐   ┌──────────────────┐ │
                         │  │ Position-map │   │ Action router    │ │
                         │  │ registry     │   │ (view→shadow→LSP │ │
                         │  └──────┬───────┘   │  →result→view)   │ │
                         │         │           └────────┬─────────┘ │
                         │  ┌──────▼───────┐   ┌─────────▼────────┐ │
                         │  │ Shadow-doc   │   │ LSP session mgr  │ │
                         │  │ manager      │   │ (reuse host cfg) │ │
                         │  └──────┬───────┘   └─────────┬────────┘ │
                         └─────────┼─────────────────────┼──────────┘
                                   │                     │
                     ┌─────────────▼─────┐      ┌────────▼──────────┐
                     │ head shadow(s):   │      │  language servers │
                     │ working copy /    │      │  (per side/root,  │
                     │ head worktree     │◀────▶│   started via the │
                     │ base shadow(s):   │      │   host's config)  │
                     │ base worktree     │      └───────────────────┘
                     └───────────────────┘
```

Data flow for an action:
`view (row,col) → forward-map → (path, side, src_line) → shadow(side,path) →
{uri, position(encoded)} → client:request → result → reverse-map / present`.

---

## 4. Data model

```
DiffModel = {
  base_ref, head_ref,                       -- shas / sentinels
  files = [ File ],
}
File = { old_path?, new_path?, status, language?, hunks = [ Hunk ] }
Hunk = { old_start, new_start, header, lines = [ Line ] }
Line = { kind = "add"|"del"|"context", old_lnum?, new_lnum?, text }

PositionMap (per view) = {
  forward[row]  = { path, new_lnum, old_lnum, kind, region_id },
  reverse[path][side][src_line] = row,      -- only for currently-rendered rows
  region[region_id] = { path, first_row, last_row },
  anchor_of_hunk?(path, src_line) -> anchor  -- host-supplied, optional (§11)
}

Sides = {
  head = SideSpec, base = SideSpec
}
SideSpec = {
  kind = "workingcopy" | "worktree" | "memory",
  root,                                      -- LSP workspace root for this side
  resolve(path) -> ShadowDoc                 -- lazy; created on demand
}
ShadowDoc = { bufnr, uri, side, path, clients=[LspClient], offset_encoding }
```

The position map is the engine's real asset; a host that already tracks
line→source mapping for rendering (line numbers, sign gutters) can hand it over
directly.

---

## 5. Position mapping (precise)

**Rows.** `forward[row]` yields the source line on each side (`new_lnum` for
head, `old_lnum` for base) and the `kind`.

**Columns — aim for identity.** If the **view text is the pure code line** (no
gutter or `+/-` marker baked into the text — put those in a status/sign column
instead), then a byte column in the view equals the byte column in the source
line. Zero column math. If the view *must* embed a prefix, store `col_offset`
per row and subtract it.

**Side selection.**
- `add` → head (`new_lnum`).
- `del` → base (`old_lnum`).
- `context` → exists on both; default head, honor an explicit `side` override
  ("inspect base here").
- If the requested side's line number is `nil` (e.g. base action on an
  add-only line) the action is invalid for that side → notify or fall back.

**Encoding.** LSP `Position.character` is **UTF‑16 code units by default**;
servers advertise `positionEncoding` (`utf-8`/`utf-16`/`utf-32`). Convert the
byte column with `vim.str_utfindex(line_text, client.offset_encoding, byte_col)`
per target client. Getting this wrong silently corrupts hovers/renames on lines
with non-ASCII or tabs.

**Injected content & headers.** Decorations rendered as `virt_lines`/virtual
text (threads, notes) are extmarks and **do not shift real line numbers** —
`forward[row]` stays valid. Real rows with no map entry (file/hunk headers,
separators) make actions inert.

**Reverse map for results.** Build `reverse[path][side][src_line] → row` while
rendering (a host that draws per-line gutters or line brackets already computes
this). It only covers currently-rendered rows; §11 handles targets outside the
view.

---

## 6. Shadow documents (materialization)

The heart of "both sides." Each side needs a **real document the server can
resolve within a real project**.

### head
- **Reviewing the checked-out branch** (common): head == working copy. The real
  files already exist and the host's LSP is likely already attached. The shadow
  is just that file's buffer (open it hidden/unlisted if not already open).
  *Near-free.*
- **Reviewing an arbitrary head** (a PR you didn't check out): create a **head
  worktree** at `head_sha` and use files under it.

### base
- Always a **detached worktree**: `git worktree add --detach <tmpdir> <base_sha>`
  (shares the object store; no re-clone). Base files live under `<tmpdir>/path`.
- Immutable (fixed sha) → the base shadow is stable for the session.

### memory-URI fallback (documented, limited)
Instead of a worktree, feed content via `didOpen` under a synthetic URI
(`dlsp-base://<sha>/path`). Works for *single-document* features (hover on that
text) but **cross-file resolution fails** — the server resolves imports against
disk (head state), not the synthetic base graph. Use only where worktrees are
impossible; mark base cross-file actions unsupported.

### Attaching the LSP
- Start the host's configured server for the language, **rooted at that side's
  root** (`vim.lsp.start(config_with_root)`), then `vim.lsp.buf_attach_client`
  the shadow buffer so `didOpen` fires. Reuse the host's server table by
  language (see §7).
- One client per `(server, root)`. Because base root ≠ head root, base gets its
  own client instance — this is *why* both versions of a path coexist cleanly.

### Lifecycle
- **Lazy**: create a shadow (and its client) on the first action needing it;
  cache by `(side, path)` and by `(server, root)`.
- **Pre-warm** (optional): when the host navigates to a section, open that
  section's head shadows in the background so the first hover is instant.
- **Cleanup** on teardown: wipe hidden shadow buffers; `git worktree remove` the
  base (and head) worktrees. Guard against **stale worktrees** on crash with a
  bounded temp dir + a prune on next start.

### Staleness
- If reviewing **working-tree** changes and the user edits mid-review, the diff
  and `forward[row]` drift. Options: (a) freeze head into a snapshot buffer at
  review start; (b) re-derive the diff/map on demand. Base is always stable.

---

## 7. LSP session management (reuse, don't reinvent)

- The host provides a **server resolver**: `language, root → server config`
  (command, init options, capabilities, `on_attach`). In Neovim this is exactly
  what `vim.lsp.config` / lspconfig already encode; the engine borrows it.
- The engine starts/stops clients and tracks `offset_encoding` and capabilities.
- **Capability gating**: before offering an action, check the client advertises
  it (`server_capabilities.referencesProvider`, etc.); otherwise report the
  action as unsupported for that side.
- **Do not double-index head**: if head == working copy and a client is already
  running there, reuse it rather than starting a second.

---

## 8. Running a request against an *unfocused* shadow

You must not yank the user's cursor into a hidden buffer. Two viable techniques:

**A. Hand-built params + direct client request (preferred).**
```
local sd = sides[side].resolve(path)                 -- ShadowDoc (lazy)
local client = pick_capable_client(sd.clients, method)
local enc = client.offset_encoding                    -- 'utf-16' etc.
local line_text = get_line(sd.bufnr, src_line)        -- for encoding
local ch = vim.str_utfindex(line_text, enc, byte_col) -- byte → code units
local params = {
  textDocument = { uri = sd.uri },
  position = { line = src_line - 1, character = ch },
  context = ...,                                       -- refs: includeDeclaration
}
client:request(method, params, function(err, result)
  present(normalize(result))                           -- §11
end, sd.bufnr)
```

**B. Offscreen window + `make_position_params`.** Put the shadow in a 1×1
hidden float, set its cursor, call `vim.lsp.util.make_position_params(win, enc)`.
Simpler but spawns transient windows; (A) is cleaner for a library.

Response handling reuses `vim.lsp.util` (floating preview for hover/signature,
`locations_to_items`/`show_document` for locations), but the *decision* of how to
show it is delegated to the host (§11).

---

## 9. Action catalog

**Read-only tier (Tier 1/2)** — the sweet spot for review:

| Action | Input side | Target resolution | Notes |
|---|---|---|---|
| hover | cursor side | in-place | float at view cursor |
| signatureHelp | cursor side | in-place | only meaningful mid-expression |
| definition / declaration / typeDefinition / implementation | cursor side | Location(s) → §11 | most-used |
| references | cursor side | Location list → §11 | badge "in this diff" vs elsewhere = **blast radius** |
| documentHighlight | cursor side | reverse-map to view rows | highlight occurrences in the visible hunk |
| documentSymbol | per side | outline of the file each side | powers **structural diff** (§10) |
| workspaceSymbol | either root | list | jump anywhere |
| diagnostics | per side | reverse-map + list | **first-class** (§10) |
| semanticTokens / inlayHints | per side | overlay on view rows | optional polish |

**Mutating tier (guarded, later)** — rename, codeAction/quickfix, formatting.
Policy options: apply only to the **head working copy** when it is the live
branch; refuse edits to base/worktrees; or convert an edit into a **suggested
patch** to hand back to the host (e.g. as a review suggestion) rather than
applying it. See §16.

---

## 10. Diagnostics as a first-class review feature

The synthetic surface makes diagnostics uniquely valuable.

- **Collect** diagnostics per shadow — push (`textDocument/publishDiagnostics`)
  or pull (`textDocument/diagnostic`, `workspace/diagnostic`). Prefer pull where
  supported for on-demand base analysis.
- **Map to view rows** via the reverse map; the host renders them as
  extmarks/signs/virtual text on the exact hunk lines. Diagnostics on lines not
  in the diff are dropped or summarized.
- **Diagnostic diff (headline feature).** Run diagnostics on **base and head**,
  match by *content*, not line (lines shift):
  - key = `(normalized message, severity, enclosing-symbol-or-nearest-node,
    source)`; ignore line/col in the key.
  - classify each head diagnostic as **introduced** (no base match), **fixed**
    (base-only), or **pre-existing** (matched).
  - surface **introduced** loudly; dim/hide pre-existing. "Only show problems
    this change adds" is the killer review filter.
  - caveats: message churn/renames create false introduced/fixed pairs → fuzzy
    match on message; anchor to enclosing `documentSymbol` for stability.
- Requires the base shadow → Tier 2.

---

## 11. Result presentation (host-owned)

The engine returns a **normalized Result** and a helper to reverse-map any
`Location` to a view position (or "not in view"). The host chooses among:

1. **Jump in view** — target `(path, side, line)` reverse-maps into the current
   view → move the cursor there.
2. **Navigate the journey** — target is in the diff but in a *different* section:
   the host supplies `anchor_of_hunk(path, line)`; engine returns the anchor so
   the host can switch section + position. (Keeps the reviewer inside a curated
   flow — nicer than an IDE.)
3. **Peek** — render the target region *from the shadow buffer* (real file, real
   syntax, LSP-aware) in a floating window; reviewer never leaves the diff.
4. **Teleport out** — open the real file from the correct worktree/working copy
   at the location for a full session.
5. **List** — references/symbols to a quickfix/telescope-like picker, each item
   badged in/out of the diff.

Engine surface for this:
```
engine.reverse_map(view, location) -> { in_view=bool, row?, anchor? }
engine.peek_source(location) -> { bufnr (shadow), range }   -- host draws float
```

---

## 12. Base-side viability & the dependency problem

A fresh base worktree has **no build artifacts or dependencies** (`node_modules`,
`.venv`, `target`, `bin`), so base-side LSP quality can be poor (unresolved
imports → weak definitions/diagnostics).

Mitigations, roughly best-first:
- **Symlink dependency/cache dirs** from the main checkout into the base
  worktree (`node_modules`, `.venv`, `vendor`, gopls/rust-analyzer caches). Fast,
  usually correct; occasionally stale if deps changed between base and head.
- Share the server's **global cache** (e.g. `GOMODCACHE`, cargo registry) via
  env so the base client reuses downloads.
- Per-language notes: TS/JS → `node_modules`; Python (pyright/pylsp) → venv on
  path; Go (gopls) → module cache + `GOFLAGS=-mod=mod`; Rust (rust-analyzer) →
  `target` + registry; Java → build tool imports (heavy).
- If base analysis is infeasible for a language, **downgrade base actions to
  "unsupported"** (or approximate against head with a visible warning) rather
  than returning wrong answers.

---

## 13. Tiers & capability negotiation

- **Tier 0 — none/treesitter**: syntax + structure only, in-process, no LSP, no
  worktree. (A host may already provide this; the engine is dormant.)
- **Tier 1 — head LSP**: map view→working copy, reuse the running client. Cheap;
  covers most day-to-day "what is this / where's it defined / who calls it."
- **Tier 2 — both sides**: base worktree + second client, created lazily on the
  first base action. Unlocks base hover/def/refs and diagnostic-diff.

The engine exposes `capability(side, action) -> supported|unsupported|degraded`
so the host can gray out keys and set expectations. Same action API at every
tier.

---

## 14. Source acquisition (pluggable provider)

The engine consumes a `Provider` that yields the DiffModel **and can materialize
side trees**:

```
Provider = {
  resolve() -> { base_ref, head_ref, files[], diff_text|per_file_diff },
  worktree(side) -> root_path,       -- lazily add/return a worktree (or nil for workingcopy)
  head_is_workingcopy() -> bool,
}
```

Concrete providers:
- **Local git**: branch vs merge-base (`A...B`), working-tree, staged. head =
  working copy; base = worktree at merge-base.
- **Forge PR** (GitHub/GitLab/Gerrit): fetch `refs/pull/<n>/head` + base;
  head + base worktrees. (Diff text can come from the forge API for speed, but
  LSP still needs real trees.)

---

## 15. Concurrency, performance, caching

- **Lazy everything**; cache shadows and clients; pre-warm the current section.
- **Debounce** diagnostics; cache per shadow; invalidate on `didChange`.
- **Cancel in-flight** requests on cursor move (hover) or navigation
  (`client:cancel_request`).
- Prefer **single-file / limited workspace** server modes to avoid full-repo
  indexing where a server supports it; scope roots tightly.
- Avoid indexing head twice (reuse working-copy client).
- Budget: first head hover should feel instant after pre-warm; first base action
  pays a one-time worktree + index cost (show progress, do it async).

---

## 16. Mutations policy

Reviews are read-mostly, but rename/quickfix are tempting. Options, safest-first:
1. **Disabled** (default). Simple, safe.
2. **Head-working-copy only**: apply `WorkspaceEdit` only when head is the live
   branch and all edited files are under it; refuse edits touching base or a
   worktree.
3. **Suggestion mode**: don't apply; convert the `WorkspaceEdit` to a patch and
   hand it to the host to attach as a review *suggested change*. This is the most
   review-native and forge-friendly.

Never apply edits to a detached worktree the user won't keep.

---

## 17. Edge cases & failure modes

- **Line existence**: `del` lines are base-only; `add` lines are head-only;
  `context` on both. Guard side selection accordingly.
- **Renames/copies**: `old_path ≠ new_path`; resolve base actions against
  `old_path`@base, head against `new_path`@head.
- **Binary / generated / vendored / submodule** files: no LSP; skip.
- **File-mode-only / permission changes**: no content diff; inert.
- **CRLF / encodings / BOM**: normalize; keep byte offsets honest for the col
  map.
- **Very large files**: cap or stream; some servers choke.
- **Missing parser/server** for a language → Tier-0 fallback.
- **Server crash / restart**: transparently restart the client; invalidate its
  shadows' caches.
- **`worktree add` failures**: locked/existing worktree, path collision, dirty
  index → surface a clear error; fall back to memory-URI (limited) or head-only.
- **Stale worktrees** after a crash → prune on next start (namespaced temp dir).
- **Multi-root vs per-root servers**: some servers prefer one process with
  multiple `workspaceFolders`; others one per root. Make it a per-server policy.
- **Monorepos**: base worktree indexing can be huge → scope, or restrict base to
  hover/local-diagnostics only.
- **Position drift** on working-copy edits (§6 staleness).
- **Requests racing shadow creation**: queue actions behind shadow-ready.

---

## 18. Safety & security (do not skip)

Running a language server over a **base worktree checked out from an untrusted
PR** can execute that code's toolchain — many servers run build scripts, plugins,
`package.json` lifecycle hooks, `build.rs`, gradle, etc. **This is arbitrary code
execution from the PR.**

- Treat untrusted PRs as **opt-in**; default to head-only (which is the code the
  reviewer already trusts enough to have checked out) for untrusted sources.
- Sandbox base servers where possible (container/namespace/`no-network`), or run
  with a restricted toolchain.
- Symlinked dep dirs and temp worktree perms should be least-privilege.

---

## 19. Public API sketch (agnostic)

```
engine = dlsp.new({
  server_for = function(lang, root) return {cmd=..., ...} end,  -- reuse host cfg
  temp_dir   = ...,                     -- for worktrees
})

engine:register_view(view_id, {
  map        = position_map,            -- §4/§5 (forward+reverse+region)
  sides      = { head = SideSpec, base = SideSpec },
  provider   = Provider,                -- §14 (materializes worktrees)
  anchor_of  = function(path, line) ... end,   -- optional (§11.2)
})

-- actions are async; results come back to `present`
engine:action(view_id, "definition", { row=.., col=.., side=? }, present)
engine:diagnostics(view_id, opts, present)     -- incl. { only = "introduced" }
engine:capability(view_id, side, action) -> "supported"|"unsupported"|"degraded"
engine:reverse_map(view_id, location) -> { in_view, row?, anchor? }
engine:peek_source(location) -> { bufnr, range }
engine:teardown(view_id)               -- close shadows, remove worktrees
```

Everything the host renders (floats, signs, pickers, jumps) is driven by
`present` callbacks and the small mapping helpers. The engine holds **no UI**.

---

## 20. Build phases

1. **Head-only core.** Local-git provider (head = working copy). Position map +
   `client:request` dance + encoding. Actions: hover, definition, references.
   Presentation helpers: jump-in-view + teleport-out. *No worktrees.*
   *Deliverable:* hover/def/refs on the new side of a local branch review.
2. **Head diagnostics.** Collect + reverse-map + expose for host rendering.
   Cursor-move cancellation, caching.
3. **Presentation depth.** Peek (shadow region in a float) + navigate-to-anchor.
   References list with in/out-of-diff badging.
4. **Base side (Tier 2).** Base worktree lifecycle + dep symlinking + second
   client. Base hover/def/refs. **Diagnostic-diff** and **documentSymbol
   structural diff**. Safety gating (§18).
5. **Forge provider + mutations-as-suggestions** (optional).

**Test strategy per phase:** golden fixtures of small repos (branch + base) with
known symbols; assert (a) view→shadow position mapping incl. multibyte/tabs,
(b) request routing to the correct side/root, (c) reverse-mapping of locations,
(d) diagnostic-diff classification on seeded errors. Encoding correctness gets
its own matrix (utf-8/16/32 × tabs × non-ASCII).

---

## 21. Open questions / research

- **Editor-agnostic variant.** Could the core be a **daemon** that speaks LSP to
  the servers and exposes a *higher-level* API (positions in diff coordinates,
  diagnostic-diff, blast-radius) over its own protocol? Editors become thin
  presenters. Bigger scope, but the mapping + shadow logic is editor-independent;
  only presentation is Neovim-specific in the plan above.
- **Multi-root single-process** vs **per-root clients** — per-server policy
  matrix; which servers handle two roots for the same paths cleanly?
- **Pull vs push diagnostics** availability per server; base-side on-demand
  favors pull (`textDocument/diagnostic`).
- **Encoding correctness** across servers (few still assume utf-8).
- **Dependency reconciliation** when base deps differ from head — is symlinking
  ever actively wrong (e.g. native ABI)?
- How much can be borrowed from existing two-buffer diff tools (which get
  head-side LSP "for free" by using real file buffers) vs the synthetic-buffer
  approach's need for the mapping layer.

---

## 22. Prior art to study

- **Two-real-buffer diff tools** (e.g. diffview.nvim, editor built-in diff mode):
  they render *real files* side by side, so LSP works natively on each — the
  cost is you lose curated/reordered presentation. This engine trades that for a
  synthetic view + a mapping layer, keeping presentation control.
- **gitsigns / fugitive**: hunk + blame plumbing, worktree-free diffs.
- **git worktree**: the materialization primitive.
- **LSP spec**: `positionEncoding`, pull diagnostics (`textDocument/diagnostic`,
  `workspace/diagnostic`), `workspaceFolders`, `WorkspaceEdit`.
- **Forge review models** (GitHub/Gerrit): comment threading, suggested changes,
  "files changed" semantics to mirror.
- **delta / difftastic**: structural/semantic diff ideas feeding §10.

---

## Appendix A — the one-paragraph pitch

*Most review tools show you a diff; none give you an IDE on both sides of it.
This engine makes any diff surface LSP-aware — hover, jump, find-references, and
"only the problems this change introduces" — on **both** the old and new code,
without cloning or hand-rolling an LSP client, by materializing each side as a
real document the language server already understands and mapping the reviewer's
cursor between the diff and those documents. The UI stays entirely yours.*
