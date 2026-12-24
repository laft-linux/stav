# Editor setup

`stav lsp` is a language server, and any editor that speaks the Language Server Protocol can use it. It gives every open file:

- diagnostics as you type, the ones that `stav check` reports, and the evaluation errors of a configuration. The server evaluates and validates a file with fewer steps than the command, and shows a hint when they run out
- hover with the type and doc comment of a name
- go to definition, also into imported files and part files
- find references, in the programs of all open files
- rename of a binding, a parameter, a function, a struct, a sum type or an import alias, which changes no value
- code actions that fix a misspelled name, syntax from other languages or a binding that nothing reads
- signature help while a call is written
- completion of fields, variants, module members and names in scope
- formatting, as `stav fmt` formats
- the outline of the file
- semantic highlighting, which colors every name by what it resolves to

[The `stav` command](../reference/cli#stav-lsp) describes each feature and how the server decides which program a file belongs to. A configuration file of an application that embeds Stav is checked against the application's [host interface](./host-interfaces), when the file names one.

Open `stav.lock.stav` to see lock schema diagnostics and highlighting as you edit. Package checks use the open lock, including unsaved changes. A lock on its own does not establish a package root.

The configurations below attach the server to `*.stav` files. To see migration guidance for a legacy JSON lock in your editor, associate the exact filename `stav.lock` with the `stav` filetype and reopen the file. You can also run `stav check stav.lock` in the package directory for the same guidance.

## Before you start

The server is part of the `stav` command from version 0.3.0. Check that the command is on your `PATH`:

```sh
stav --version
```

The editor starts the server itself, so there is nothing to keep running. Stav files use the `.stav` extension and are indented with two spaces, which is what the formatter writes.

## Neovim

Neovim 0.11 and newer configure language servers without plugins. Put this in your configuration, for example in `init.lua`:

```lua
vim.filetype.add({ extension = { stav = "stav" } })

vim.lsp.config("stav", {
  cmd = { "stav", "lsp" },
  filetypes = { "stav" },
  root_markers = { "stav.pkg.stav", ".git" },
})
vim.lsp.enable("stav")
```

The server checks each file from its own directory, so the root markers only decide which files share one server process.

Comments start with `#`. To make `gc` comment lines out, add `ftplugin/stav.lua` to your configuration directory:

```lua
vim.bo.commentstring = "# %s"
vim.bo.expandtab = true
vim.bo.shiftwidth = 2
```

To format on save, run the server's formatter before each write:

```lua
vim.api.nvim_create_autocmd("BufWritePre", {
  pattern = "*.stav",
  callback = function(ev)
    vim.lsp.buf.format({ bufnr = ev.buf, name = "stav" })
  end,
})
```

Hover is `K`, go to definition is `gd` once you map it to `vim.lsp.buf.definition`, and `gO` shows the outline. Semantic highlighting needs no setup. Colorschemes style the `@lsp.type.*` groups it uses.

## Helix

Add the language and its server to `~/.config/helix/languages.toml`:

```toml
[language-server.stav]
command = "stav"
args = ["lsp"]

[[language]]
name = "stav"
scope = "source.stav"
file-types = ["stav"]
roots = ["stav.pkg.stav"]
comment-token = "#"
indent = { tab-width = 2, unit = "  " }
language-servers = ["stav"]
auto-format = true
```

`auto-format` formats each file when it is saved. `hx --health stav` shows whether Helix finds the server.

## Emacs

Emacs 29 and newer include Eglot, a client for language servers. Stav has no major mode of its own yet, so define a small one in your init file and point Eglot at the server:

```elisp
(define-derived-mode stav-mode prog-mode "Stav"
  "Major mode for Stav files."
  (setq-local comment-start "# ")
  (setq-local comment-start-skip "#+ *")
  (setq-local indent-tabs-mode nil)
  (setq-local tab-width 2))

(add-to-list 'auto-mode-alist '("\\.stav\\'" . stav-mode))

(with-eval-after-load 'eglot
  (add-to-list 'eglot-server-programs '(stav-mode "stav" "lsp")))

(add-hook 'stav-mode-hook #'eglot-ensure)
```

`M-x eglot-format-buffer` formats the file.

## VS Code

VS Code starts a language server only through an extension. The one for Stav is in the repository and is not published, so you build it yourself with [bun](https://bun.sh):

```sh
git clone https://github.com/laft-linux/stav
cd stav/editors/vscode
bun install --frozen-lockfile
bun run build
code --install-extension stav.vsix
```

Reload the window afterwards. The extension highlights `*.stav` files and starts `stav lsp` when you open the first one. It downloads nothing and sends no telemetry. When `stav` does not run, it shows a message that links the [installation page](./installation).

If the command is not on the `PATH` of the editor, set its absolute path in your settings:

```json
{
  "stav.path": "/path/to/stav"
}
```

The settings of a folder can set `stav.path` too, but only once you trust the folder. Until then the extension runs the command of your own settings. Reload the window after you change the path or trust a folder that sets it.

To format on save, add this to your settings:

```json
{
  "[stav]": { "editor.formatOnSave": true }
}
```

## Zed

Zed defines a language only in an extension with a tree-sitter grammar. Stav does not publish one yet.

## Other editors

Any client for the Language Server Protocol works. The server needs:

| Setting | Value |
|---|---|
| Command | `stav lsp`, speaking over standard input and output |
| Language identifier | `stav` |
| Files | `*.stav` |
| Root markers | `stav.pkg.stav`, or the root of the repository |

It counts positions in UTF-16 code units, the protocol's default, and in UTF-8 bytes when the client offers them. It needs no initialization options.

For highlighting without the server, the repository has a TextMate grammar in [`editors/textmate`](https://github.com/laft-linux/stav/tree/main/editors/textmate).

## Options

`stav lsp` takes three options, which go after `lsp` in the command the editor runs:

- `--std <DIR>` serves the module `std/<name>` from the file `<DIR>/<name>.stav`, as it does for `stav check`.
- `--profile script` checks every file that names no host interface under the `script` profile, which allows recursion. An interface sets the profile of the files that name it.
- `--offline` never downloads a host interface that a URL names, and uses only the copies that are cached.

For example, in Neovim the command becomes `{ "stav", "lsp", "--std", "/path/to/std" }`.

## Formatting without a server

`stav fmt` formats files from the command line too, which suits editors without a language client and hooks that run before a commit:

```sh
stav fmt .
```
