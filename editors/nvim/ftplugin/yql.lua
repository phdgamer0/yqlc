-- Filetype settings for YQL buffers.
if vim.b.did_ftplugin then
  return
end
vim.b.did_ftplugin = true

local opt = vim.opt_local
opt.commentstring = "-- %s"
-- `---` doc comments first so `gq` and `o` continue them; `--` line comments; nested `/* */`.
opt.comments = "b:---,b:--,s1:/*,mb:*,ex:*/"
opt.formatoptions:remove("t")
opt.formatoptions:append("croqlj")
opt.expandtab = true
opt.shiftwidth = 2
opt.softtabstop = 2
opt.suffixesadd = ".yql"
opt.iskeyword = "@,48-57,_,192-255"

vim.b.undo_ftplugin = table.concat({
  "setlocal commentstring< comments< formatoptions< expandtab< shiftwidth< softtabstop<",
  "suffixesadd< iskeyword<",
}, " ")
