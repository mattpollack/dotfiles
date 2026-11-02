-- Minimal init for running cairn's tests headlessly:
--   nvim --headless -u lua/cairn/tests/minimal_init.lua \
--     -c "PlenaryBustedDirectory lua/cairn/tests { minimal_init = 'lua/cairn/tests/minimal_init.lua' }"
-- (run from the config/nvim directory)

local this = debug.getinfo(1, 'S').source:sub(2)
-- tests -> cairn -> lua -> nvim  (the config root that contains lua/cairn)
local nvim_root = vim.fn.fnamemodify(this, ':p:h:h:h:h')
vim.opt.runtimepath:append(nvim_root)

-- Find plenary wherever vim.pack / a package manager put it.
local data = vim.fn.stdpath('data')
local found = {}
vim.list_extend(found, vim.fn.glob(data .. '/site/pack/*/opt/plenary.nvim', false, true))
vim.list_extend(found, vim.fn.glob(data .. '/site/pack/*/start/plenary.nvim', false, true))
for _, p in ipairs(found) do
  vim.opt.runtimepath:append(p)
end
pcall(vim.cmd, 'runtime plugin/plenary.vim')
