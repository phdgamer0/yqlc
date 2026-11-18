-- Neovim support for YQL: registers the `yqlc lsp` language server.
--
--   require("yql").setup({
--     cmd = { "yqlc", "lsp" },   -- or { "/path/to/yqlc", "lsp" }
--   })
--
-- On Neovim >= 0.11 this uses vim.lsp.config / vim.lsp.enable. On older versions it starts the
-- client from a FileType autocmd with vim.lsp.start.

local M = {}

M.defaults = {
  -- Command that starts the server (LSP over stdio).
  cmd = { "yqlc", "lsp" },
  filetypes = { "yql" },
  -- The server only needs file paths (DB paths are relative to each .yql file), so a root is
  -- optional; when none of these markers is found the directory of the file is used.
  root_markers = { ".git", "Cargo.toml" },
  -- Passed through to the client config.
  on_attach = nil,
  capabilities = nil,
  -- Warn once if the server binary is not executable.
  warn_missing = true,
  -- Highlight ```yql code blocks in Markdown (adds "yql" to g:markdown_fenced_languages, which
  -- Vim's Markdown syntax reads).
  markdown = true,
}

M.name = "yqlc"

local function root_dir_for(bufnr, markers)
  local fname = vim.api.nvim_buf_get_name(bufnr)
  if fname == "" then
    return nil
  end
  local found = vim.fs.find(markers, { upward = true, path = vim.fs.dirname(fname) })[1]
  if found then
    return vim.fs.dirname(found)
  end
  return vim.fs.dirname(fname)
end

local function check_cmd(cmd, warn)
  if not warn or type(cmd) ~= "table" then
    return
  end
  if vim.fn.executable(cmd[1]) ~= 1 then
    vim.schedule(function()
      vim.notify(
        ("yql: language server `%s` not found; set `cmd` in require('yql').setup()"):format(cmd[1]),
        vim.log.levels.WARN
      )
    end)
  end
end

function M.setup(opts)
  opts = vim.tbl_deep_extend("force", {}, M.defaults, opts or {})
  if type(opts.cmd) == "string" then
    opts.cmd = { opts.cmd, "lsp" }
  end
  M.options = opts

  vim.filetype.add({ extension = { yql = "yql" } })
  check_cmd(opts.cmd, opts.warn_missing)
  if opts.markdown then
    local fenced = vim.g.markdown_fenced_languages or {}
    if not vim.tbl_contains(fenced, "yql") then
      table.insert(fenced, "yql")
      vim.g.markdown_fenced_languages = fenced
    end
  end

  local config = {
    cmd = opts.cmd,
    filetypes = opts.filetypes,
    on_attach = opts.on_attach,
    capabilities = opts.capabilities,
  }

  if vim.lsp.config and vim.lsp.enable then
    -- Neovim >= 0.11
    config.root_dir = function(bufnr, on_dir)
      -- Only real files: the server resolves DB paths relative to the file.
      if vim.bo[bufnr].buftype == "" and vim.api.nvim_buf_get_name(bufnr) ~= "" then
        on_dir(root_dir_for(bufnr, opts.root_markers))
      end
    end
    vim.lsp.config(M.name, config)
    vim.lsp.enable(M.name)
    return
  end

  -- Neovim < 0.11
  local group = vim.api.nvim_create_augroup("yql_lsp", { clear = true })
  vim.api.nvim_create_autocmd("FileType", {
    group = group,
    pattern = opts.filetypes,
    callback = function(args)
      local bufnr = args.buf
      if vim.bo[bufnr].buftype ~= "" or vim.api.nvim_buf_get_name(bufnr) == "" then
        return
      end
      local start_config = vim.tbl_extend("force", config, {
        name = M.name,
        root_dir = root_dir_for(bufnr, opts.root_markers),
      })
      start_config.filetypes = nil
      vim.lsp.start(start_config, { bufnr = bufnr })
    end,
  })
  -- Buffers that were already open before setup() ran.
  for _, bufnr in ipairs(vim.api.nvim_list_bufs()) do
    if vim.api.nvim_buf_is_loaded(bufnr) and vim.tbl_contains(opts.filetypes, vim.bo[bufnr].filetype) then
      vim.api.nvim_exec_autocmds("FileType", { group = group, buffer = bufnr })
    end
  end
end

return M
