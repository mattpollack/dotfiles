local function get_visual_selection()
  vim.cmd('noau normal! "vy"')
  local text = vim.fn.getreg('v')
  vim.fn.setreg('v', {})

  text = string.gsub(text, "\n", "")
  if #text > 0 then
    return text
  else
    return ''
  end
end

vim.keymap.set("n", "<C-d>", "<C-d>zz")
vim.keymap.set("n", "<C-u>", "<C-u>zz")
vim.keymap.set("n", "<C-f>", "<C-f>zz")
vim.keymap.set("n", "<C-b>", "<C-b>zz")
vim.keymap.set("n", "n", "nzz")
vim.keymap.set("n", "N", "Nzz")
vim.keymap.set("n", "<C-i>", "<C-i>zz")
vim.keymap.set("n", "<C-o>", "<C-o>zz")

local options = require('options')

if options.is_work_computer() then
  vim.api.nvim_set_keymap("i", "<C-y>", 'copilot#Accept("<CR>")', { silent = true, expr = true })
end

local builtin = require('telescope.builtin')
local telescope = require("telescope")

-- [P]ROJECT
vim.keymap.set('n', '<leader>pl', vim.cmd.Oil, { desc = "[P]roject [L]isting" })
vim.keymap.set('n', '<leader>pf', function()
  -- Use git_files in git repos to respect .gitignore, fallback to find_files
  local ok = pcall(builtin.git_files, { show_untracked = true })
  if not ok then
    builtin.find_files()
  end
end, { desc = "[P]roject [F]ind" })
vim.keymap.set({ 'n', 'v' }, '<leader>pg',
  function() telescope.extensions.live_grep_args.live_grep_args({ default_text = get_visual_selection() }) end,
  { desc = "[P]roject [G]rep" })

-- [G]IT
vim.keymap.set('n', '<leader>gs', vim.cmd.Git, { desc = "[G]it [S]tatus" })
vim.keymap.set('n', '<leader>gf', builtin.git_files, { desc = "[G]it [F]iles" })
vim.keymap.set('n', '<leader>gd', vim.cmd.DiffviewOpen, { desc = "[G]it [D]iff" })
vim.keymap.set('n', '<leader>gc', vim.cmd.DiffviewClose, { desc = "[G]it [C]lose Diff" })
vim.keymap.set('n', '<leader>gh', function() vim.cmd.DiffviewFileHistory('%') end, { desc = "[G]it [H]istory (file)" })
vim.keymap.set('n', '<leader>gH', vim.cmd.DiffviewFileHistory, { desc = "[G]it [H]istory (repo)" })

-- [C]ODE-REVIEW (cairn) — AI-guided review journeys. Entry points:
vim.keymap.set('n', '<leader>cr', '<cmd>CairnReview<CR>', { desc = "[C]ode-review: [R]eview branch vs base" })
vim.keymap.set('n', '<leader>cw', '<cmd>CairnReviewWorking<CR>', { desc = "[C]ode-review: [W]orking tree" })
vim.keymap.set('n', '<leader>cs', '<cmd>CairnReviewStaged<CR>', { desc = "[C]ode-review: [S]taged" })
vim.keymap.set('n', '<leader>cp', '<cmd>CairnReviewPR<CR>', { desc = "[C]ode-review: [P]R (infer from branch)" })
vim.keymap.set('n', '<leader>cP', function()
  vim.ui.input({ prompt = 'Cairn — review PR number: ' }, function(n)
    if n and n ~= '' then vim.cmd('CairnReviewPR ' .. n) end
  end)
end, { desc = "[C]ode-review: [P]R by number" })
vim.keymap.set('n', '<leader>cR', '<cmd>CairnRecompute<CR>', { desc = "[C]ode-review: clear cache + [R]ecompute" })
vim.keymap.set('n', '<leader>cq', '<cmd>CairnClose<CR>', { desc = "[C]ode-review: [Q]uit review" })

-- [L]SP
local function lsp_keymaps(opts)
  vim.keymap.set('n', '<leader>lr', vim.lsp.buf.rename, opts)
  vim.keymap.set('n', '<leader>la', vim.lsp.buf.code_action, opts)
  vim.keymap.set('n', '<leader>lf', vim.lsp.buf.format, opts)
  vim.keymap.set('n', '<leader>lt', vim.lsp.buf.type_definition, opts)
  vim.keymap.set('n', '<leader>lh', vim.lsp.buf.hover, opts)
  vim.keymap.set('n', '<leader>le', vim.diagnostic.open_float, opts)
  vim.keymap.set('n', '<leader>lgd', vim.lsp.buf.definition, opts)
  vim.keymap.set('n', '<leader>lgr', builtin.lsp_references, opts)
  vim.keymap.set('n', '<leader>lgi', vim.lsp.buf.implementation, opts)
  vim.keymap.set('n', '<leader>ls', function()
    local clients = vim.lsp.get_clients({ bufnr = 0 })
    if #clients == 0 then
      print("No LSP clients attached to current buffer")
    else
      for _, client in ipairs(clients) do
        print("LSP client: " .. client.name .. " (ID: " .. client.id .. ")")
      end
    end
  end, opts)
end
lsp_keymaps()

-- [D]iagnostic
vim.keymap.set('n', '<leader>dn', vim.diagnostic.goto_next, { desc = "[D]iagnostic [N]ext" })
vim.keymap.set('n', '<leader>dp', vim.diagnostic.goto_prev, { desc = "[D]iagnostic [P]revious" })

-- [Q]uickfix
vim.keymap.set('n', '<leader>qq', function()
  if vim.fn.getwininfo(vim.fn.getqflist({ winid = 0 }).winid)[1] then
    vim.cmd.cclose()
  else
    vim.cmd.copen()
  end
end, { desc = "[Q]uickfix Toggle" })

vim.keymap.set('n', '<leader>qn', vim.cmd.cnext, { desc = "[Q]uickfix Next" })
vim.keymap.set('n', '<leader>qp', vim.cmd.cprev, { desc = "[Q]uickfix Prev" })
vim.keymap.set('n', '<leader>qd', vim.diagnostic.setqflist, { desc = "[Q]uickfix [D]iagnostics" })
vim.keymap.set('n', '<leader>qg', ':Git mergetool<CR>', { desc = "[Q]uickfix [G]it Merge Tool" })
vim.keymap.set('n', '<leader>qc', function()
  vim.fn.setqflist({}); vim.cmd.cclose()
end, { desc = "[Q]uickfix [C]lear" })
vim.keymap.set('n', '<leader>qs', ':SearchToQF<CR>', { desc = "[Q]uickfix [S]earch" })

-- DAP De[b]ug
local dap = require('dap')

vim.keymap.set('n', '<leader>bc', dap.continue, { desc = "De[b]ug [C]ontinue" })
vim.keymap.set('n', '<leader>bi', dap.step_into, { desc = "De[b]ug Step [I]nto" })
vim.keymap.set('n', '<leader>bo', dap.step_out, { desc = "De[b]ug Step [O]ut" })
vim.keymap.set('n', '<leader>br', dap.repl.toggle, { desc = "De[b]ug [R]epl" })
vim.keymap.set('n', '<leader>bp', dap.toggle_breakpoint, { desc = "De[b]ug Break[p]oint" })

-- [H]arpoon
local harpoon = require("harpoon")

vim.keymap.set("n", "<leader>ha", function() harpoon:list():add() end, { desc = "Harpoon [a]dd" })
vim.keymap.set("n", "<leader>hl", function() harpoon.ui:toggle_quick_menu(harpoon:list()) end,
  { desc = "Harpoon [l]ist" })

-- [Z]en mode
vim.keymap.set('n', '<leader>z', function()
  require("zen-mode").toggle({
    window = {
      width = 1.0
    }
  })
end, { desc = "[Z]en mode toggle (single buffer only)" })

-- [T]ab
vim.keymap.set('n', '<leader>tn', vim.cmd.tabnew, { desc = "[T]ab [N]ew" })
vim.keymap.set('n', '<leader>tc', vim.cmd.tabclose, { desc = "[T]ab [C]lose" })
vim.keymap.set('n', '<leader>to', vim.cmd.tabonly, { desc = "[T]ab [O]nly (close others)" })
vim.keymap.set('n', '<leader>th', vim.cmd.tabprevious, { desc = "[T]ab previous ([h])" })
vim.keymap.set('n', '<leader>tl', vim.cmd.tabnext, { desc = "[T]ab next ([l])" })

-- Jump to tab by index (1-9)
for i = 1, 9 do
  vim.keymap.set('n', '<leader>t' .. i, function() vim.cmd('tabnext ' .. i) end, { desc = "[T]ab jump to " .. i })
end

-- [M]arks
-- vim.keymap.set('n', '<leader>m', 'm', { desc = "[M]ark: Set mark [x]" })
-- vim.keymap.set('n', '<leader>m,', 'm,', { desc = "[M]ark: Set next available" })
-- vim.keymap.set('n', '<leader>m;', 'm;', { desc = "[M]ark: Toggle next available" })
-- vim.keymap.set('n', '<leader>md', 'dm', { desc = "[M]ark: [D]elete mark [x]" })
-- vim.keymap.set('n', '<leader>md-', 'dm-', { desc = "[M]ark: [D]elete all on line" })
-- vim.keymap.set('n', '<leader>md<space>', 'dm<space>', { desc = "[M]ark: [D]elete all in buffer" })
-- vim.keymap.set('n', '<leader>mn', 'm]', { desc = "[M]ark: [N]ext mark" })
-- vim.keymap.set('n', '<leader>mp', 'm[', { desc = "[M]ark: [P]revious mark" })
-- vim.keymap.set('n', '<leader>mv', 'm:', { desc = "[M]ark: Pre[v]iew mark" })
--
-- -- Bookmarks (0-9)
-- for i = 0, 9 do
--   vim.keymap.set('n', '<leader>m' .. i, 'm' .. i, { desc = "[M]ark: Add bookmark " .. i })
--   vim.keymap.set('n', '<leader>md' .. i, 'dm' .. i, { desc = "[M]ark: [D]elete bookmark " .. i })
-- end
-- vim.keymap.set('n', '<leader>m}', 'm}', { desc = "[M]ark: Next bookmark (same type)" })
-- vim.keymap.set('n', '<leader>m{', 'm{', { desc = "[M]ark: Previous bookmark (same type)" })
-- vim.keymap.set('n', '<leader>md=', 'dm=', { desc = "[M]ark: [D]elete bookmark under cursor" })

-- [M]CP: the Neovim <-> Claude Code bridge socket is now started automatically
-- per tmux session (see lua/nvim-mcp.lua); no manual toggle needed.


return {
  lsp_keymaps = lsp_keymaps
}
