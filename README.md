<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/icon/logo-dark.svg">
    <img src="assets/icon/logo-light.svg" alt="" width="40" align="top">
  </picture>
  kod
</h1>

[![License](https://img.shields.io/github/license/rakunlabs/kod?color=red&style=flat-square)](https://raw.githubusercontent.com/rakunlabs/kod/main/LICENSE)
[![GitHub Workflow Status](https://img.shields.io/github/actions/workflow/status/rakunlabs/kod/ci.yml?branch=main&logo=github&style=flat-square&label=ci)](https://github.com/rakunlabs/kod/actions)
[![Release](https://img.shields.io/github/v/release/rakunlabs/kod?style=flat-square)](https://github.com/rakunlabs/kod/releases/latest)

A code editor written in Rust, drawn on the GPU with [Rune](https://github.com/anomalyco/rune).

![The file tree next to a Rust file](docs/editor.png)

kod is at an early stage. It edits files with syntax highlighting and multiple cursors, searches files and folders, and uses language servers for completions, problems, fixes, renaming and definitions. It marks what changed since the last git commit, and has a terminal and a debugger.

## Install

On Linux and macOS (x86-64 and arm64):

```sh
curl -fsSL https://raw.githubusercontent.com/rakunlabs/kod/main/install.sh | sh
```

This downloads the [latest release](https://github.com/rakunlabs/kod/releases/latest), checks its SHA-256 checksum and puts `kod` in `~/.local/bin`. Set `KOD_INSTALL_DIR` to use another folder, or `KOD_VERSION` to choose a version.

On Windows, download `kod-windows-x86_64.zip` from the [latest release](https://github.com/rakunlabs/kod/releases/latest) and unpack it into a folder in your `PATH`.

The Linux binaries need glibc 2.35 or newer.

The programs are not signed. Windows shows a warning at the first start: choose `More info` and `Run anyway`. On macOS, use the command above, as the system refuses programs that a browser has downloaded.

To let the page of an invitation open kod, run `kod register` once. On Linux, `install.sh` does that, and it also puts kod into the menu of your desktop. On macOS this is not possible yet.

[`CHANGELOG.md`](CHANGELOG.md) says what is new in each version.

## Use

```sh
kod .               # a folder
kod . src/main.rs   # a folder and a file in it
```

The terminal stays free while kod is open. To have a command wait until you close the window, put `--foreground` first, as in `git config --global core.editor "kod --foreground"`.

`Ctrl` is `Cmd` on macOS, except in `Ctrl+Tab`, `Ctrl+G`, `Ctrl+-` for going back, and `Ctrl+Space`.

| Key | Does |
|---|---|
| `Ctrl+O` `Ctrl+Shift+O` | Open a file, open a folder |
| `Ctrl+N`, or double-click beside the tabs | New file |
| `Ctrl+S` `Ctrl+Shift+S` | Save, save as |
| `Ctrl+W` | Close the tab |
| `Ctrl+Tab` `Ctrl+Shift+Tab` | Next tab, previous tab |
| `Ctrl+\` | Split the editor to the right |
| `Ctrl+Shift+J` | Split it down |
| `Ctrl+1` … `Ctrl+9` | Go to that split |
| `Ctrl+P` | Go to a file by name |
| `Ctrl+R` `Ctrl+T` | Go to a function, type or the like in the file, in the folder |
| `Ctrl+Shift+P` `F1` | Show all commands |
| `Ctrl+F` `F3` `Shift+F3` | Find in the file, next match, previous match |
| `Ctrl+H` (`Cmd+Alt+F` on macOS) | Find and replace |
| `Alt+C` `Alt+W` `Alt+R` | While searching: match case, whole words, regular expression |
| `Ctrl+Alt+Enter` | While searching: replace all |
| `Ctrl+Shift+F` | Search in the folder |
| `Ctrl+Shift+H` | Replace in the folder |
| `Ctrl+G` | Go to a line |
| `Alt` | Go to the menus |
| `F12` `Ctrl+click` | Go to the definition, or from there to where the name is used |
| `Ctrl+F12` | Go to the implementations |
| `Shift+F12` | Go to where a name is used |
| `Alt+F12` | Look at the definition without going there |
| `Shift+Alt+F12` | List where a name is used, to search in |
| `Shift+Alt+H` | Show who calls a function |
| `Alt+Left` `Alt+Right` (`Ctrl+-` `Ctrl+Shift+-` on macOS), or the side buttons of the mouse | Go back to where the cursor was, also in other files, and forward again |
| `F8` | Go to the next problem |
| `Ctrl+Space` | Show completions |
| `Tab` `Shift+Tab` | After a completion, go to the next or previous place to fill in |
| `Ctrl+Shift+Space` | Show the parameters of a call |
| `F2` | Rename in every file |
| `Ctrl+.` | Fix a problem or change the selected code |
| `Shift+Alt+F` | Format the file |
| `Alt+click` | Add a cursor |
| `Ctrl+/` | Comment or uncomment lines |
| `Ctrl+D` | Select the word, then add the next place with the same text |
| `Ctrl+Shift+L` | Select every place with the same text |
| `Ctrl+U` | Undo the last of these selections |
| `Ctrl+Alt+Up` `Ctrl+Alt+Down` | Add a cursor above, below |
| `Shift+Alt+I` | Add a cursor to the end of every selected line |
| `Ctrl+L` | Select the line |
| `Alt+Up` `Alt+Down` | Move the line up, down |
| `Shift+Alt+Up` `Shift+Alt+Down` | Copy the line up, down |
| `Ctrl+Shift+K` | Delete the line |
| `Ctrl+Enter` `Ctrl+Shift+Enter` | Insert a line below, above |
| `Ctrl+]` `Ctrl+[` | Indent, outdent the line |
| `Ctrl+Shift+[` `Ctrl+Shift+]` | Fold or unfold the function or block at the cursor |
| `Alt+Z` (`Cmd+Alt+Z` on macOS) | Wrap long lines, or scroll sideways |
| `Ctrl+Shift+\` | Go to the matching bracket |
| `Ctrl+X` `Ctrl+C` with nothing selected | Cut or copy the line |
| `Ctrl+B` | Show or hide the sidebar |
| `Ctrl+Shift+E` `Ctrl+Shift+G` | Show the files or git in the sidebar |
| `Alt+F5` `Shift+Alt+F5` | Go to the next or previous conflict |
| `Alt+PageUp` `Alt+PageDown` | In a comparison, go to the older or newer change of the file |
| `Ctrl+=` `Ctrl+-` `Ctrl+0` | Zoom in, zoom out, reset the zoom |
| `Ctrl+wheel` | Zoom |
| `F5` | Start the program in the debugger, or continue |
| `F9` `Shift+F9` | Set a breakpoint, set its condition |
| `F10` `F11` `Shift+F11` | Step over, into, out |
| `F6` `Shift+F5` `Ctrl+Shift+F5` | Pause, stop, restart |
| `Ctrl+Shift+D` | Show or hide the debug panel |
| `Ctrl+Shift+V` | Show or hide the preview of a Markdown or SVG file |
| `` Ctrl+` `` `Ctrl+J` | Show, go to or hide the terminal |
| `` Ctrl+Shift+` `` | New terminal |
| `Ctrl+,` | Open the settings |

The command list also has commands to join, sort and trim lines, to remove duplicate ones, to change the case of text, and to skip a match while selecting with `Ctrl+D`.

Click the zoom, the indentation or the line endings in the status bar to change them. The zoom is kept for the next time. The other two are for the open file only: new lines follow the indentation you choose, and converting the lines already there is a separate choice in the same menu.

The tree and the searches leave out what `.gitignore` excludes. Searches ignore case unless `Aa` is on.

### Your own shortcuts

`Keyboard Shortcuts` in the File menu lists all commands. Click a shortcut there and press the new keys. Backspace removes it, and `Reset` puts the default back. If another command had these keys, it loses them, and kod tells you.

The changes go to `shortcuts.toml` next to the settings file. There, a command can also have several shortcuts:

```toml
"view.toggle_wrap" = "alt+w"
"file.save" = ["mod+s", "f12"]
"app.quit" = []
```

`mod` is `Cmd` on macOS and `Ctrl` elsewhere. Your own shortcuts come before the defaults. Keys that type or move the cursor need `mod`, `ctrl`, `alt` or `super`. In the modes of Vim and Helix, the keys of the mode come first, and most shortcuts stay with the program in a terminal.

### Images, PDF and Markdown

kod shows images (PNG, JPEG, GIF, WebP, BMP, ICO) and PDF files in a tab. `Ctrl+Shift+V`, or the button at the right of the tabs, opens a preview of a Markdown or SVG file in a split next to it, which follows what you type. The preview is a tab like any other, so you can drag it to another split. It closes with its file.

Markdown looks as on GitHub, in the colors of your theme: with tables, task lists, alerts such as `> [!NOTE]`, footnotes, emoji such as `:rocket:`, `<details>`, and the HTML that is common in READMEs. Formulas in LaTeX, between `$` or `$$`, and `mermaid` diagrams are drawn too. The preview shows images from your disk and downloads those with `https` addresses, such as badges, with `curl`.

### Terminal

The terminal opens under the editor, in the open folder. It runs your shell, or PowerShell on Windows. For a folder in WSL, it runs your shell inside WSL.

The terminal is that of [Ghostty](https://ghostty.org): kod uses its library, which is a part of the program. Programs that know the newer keyboard protocol can tell keys such as `Shift+Enter` and `Enter` apart. You can scroll back about 10,000 lines. Programs can show images with the [Kitty graphics protocol](https://sw.kovidgoyal.net/kitty/graphics-protocol/), such as `kitten icat` or `chafa -f kitty`, if they send them in their output and not as files.

The terminal has its own font, size and colors in the settings. Symbols that its font does not have come from OpenMono Nerd, which has those of the [Nerd Fonts](https://www.nerdfonts.com) and comes with kod.

The square at the right of the panel gives the terminal the space of the editor, and gives it back. Opening a file does that too.

While you type in the terminal, most shortcuts go to the program in it. `Ctrl+Shift+C` copies and `Ctrl+Shift+V` pastes (`Cmd+C` and `Cmd+V` on macOS). `Shift+PageUp` scrolls back. If a program uses the mouse, hold `Shift` to select text.

### Settings

`Ctrl+,` opens the settings in a tab. What you change there goes to the settings file, `~/.config/kod/settings.toml`, or `%APPDATA%\kod\settings.toml` on Windows. `Reset` puts the default back. You can also edit the file, with `Open settings.toml` in the same tab. Changes apply when you save it.

```toml
theme = "Tokyonight"
appearance = "system"  # or "dark", "light"
font = "JetBrains Mono"
font_size = 14
line_height = 1.6
keys = "vim"           # or "helix", "standard"
wrap_lines = true
ligatures = false
terminal_font = "FiraCode Nerd Font Mono"
terminal_font_size = 12
terminal_colors = "theme"  # or "standard"
minimap = false
breadcrumbs = false
sticky_lines = false
indent_colors = false
line_ends = false
line_author = true
inlay_hints = false
run_buttons = false
merge_versions = false
temporary_tabs = false
restore_tabs = false
auto_save = "delay"    # or "focus", "off"
format_on_save = true
lint = false
check_updates = false
agents = true
```

`Choose Theme` in the View menu lists the themes and shows each one as you go through the list. With `auto_save`, kod saves a file a second after you stop typing (`"delay"`) or when you go to another window (`"focus"`). It never saves the settings file or a new file without a name by itself. `format_on_save` formats a file when you save it, but not when kod saves it by itself.

The font can be one that is installed on the system. Or put its `.ttf` or `.otf` files in the `fonts` folder next to the settings file, then save the settings. The default is [OpenMono](https://openmono.com), which comes with kod.

### Updates

kod looks for a new version on GitHub when it starts and every six hours. If there is one, `Update` appears at the right of the title bar. It downloads the release, checks its SHA-256 checksum and replaces the program. `Restart to Update` then starts the new version with the same folder, and asks about unsaved files first. You can also go on working: the new version runs the next time you start kod.

`check_updates` turns this off. `Check for Updates` in the File menu still works then. Updating needs `curl` and `tar`, and a program file that your user can replace. Builds for development don't update themselves.

### CSV

Each column of a CSV or TSV file has its own color. kod finds out whether commas, semicolons, tabs or `|` separate them. The status bar names the column at the cursor, and pointing at a field does too. Rows with another number of columns than the first are marked. `Ctrl+Shift+V` shows the file as a table in a split next to the text, and a click on a row goes to it. `Align CSV Columns` and `Shrink CSV Columns` in the list of commands add and remove spaces. Files over 4 MB are shown as plain text.

### Find and replace

`Enter` in the replacement replaces the selected match and goes to the next one. With regular expressions, `$1` in the replacement is what the first group matched, `$&` the whole match, and `\n` and `\t` a line break and a tab. 

Replacing in the folder has the same options. kod first says how many matches in how many files it would replace, also those that the list has no room for. Open files change in the editor, so you can undo that and have to save them. The others change on disk. A file that changed in the meantime is left alone. Files that git ignores are not searched.

### Files

Right click the tree to create, rename, cut, copy, paste or delete files and folders. A name with `/` in it also creates the folders. `Ctrl` or `Shift` and a click select several. Drag files to move them, or hold `Ctrl` as you drop them to copy. You can also drop files from other programs. While the tree has the focus, `F2`, `Delete`, `Ctrl+X`, `Ctrl+C` and `Ctrl+V` work on files. Nothing replaces a file that exists. Deleted files go to the trash. Files in WSL have none on Windows, so kod asks before it deletes them for good.

### Vim and Helix

`keys` in the settings turns on the modes of Vim or Helix. The status bar shows the mode. Outside of insert mode, keys such as `Ctrl+D`, `Ctrl+F`, `Ctrl+R` and `Ctrl+V` do what they do there. Other shortcuts, and all but `Ctrl+W` in insert mode, stay those of kod.

- Vim: moves, counts, operators, text objects, registers, `.`, visual, line and block mode, `/`, `*`, and `gd`, `K`, `grn`, `gra`, `grr` for the language server.
- Helix: moves that select, `x`, `s`, `S`, `C`, `mi`, `ma`, `ms`, `mr`, `md`, `Space` and `g` menus.
- `:` takes `w`, `q`, `wq`, `qa`, `e file`, a line number, and `%s/old/new/g`. Patterns are regular expressions as in the rest of kod.

Macros, marks and `:set` are missing.

### Tabs

A file you open with one click in the tree gets a temporary tab, with a slanted name. The next file replaces it. To keep it, change the file, double click it or its tab, or drag the tab. Right click a tab to close the others, those to its left or right, the saved ones or all of them, and to copy its path.

When you close kod, it keeps the tabs of the folder, with their carets and where they are scrolled to, and opens them again with the folder. Without a folder or file to open, kod starts with what was open last, unless another window is open. `Open Recent Folder` in the File menu lists the folders from before. `restore_tabs` turns the tabs off.

Text that is not saved is kept too, about a second after you type it, or up to ten for large files. If kod or the system stops, the text is there again the next time you open the folder. If the file has changed since, kod asks before it saves over it. Text that you choose not to save when you close kod is not kept. These copies are in the `sessions` folder next to the settings file, and only your user can read them.

### Split editors

`Split Right` and `Split Down` show the file in a second editor next to the first one or under it, and each of them can be split again. Every split has its own tabs, and new files open in the one you used last. Drag the line between two of them to change their sizes, or double-click it to make them equal.

Drag a tab onto another split to move it there, or to the edge of one to make a new split. `Move to Next Split` in the menu of a tab does it without the mouse. A split closes with its last tab, and `Join All Splits` in the View menu goes back to one editor.

A file can be in several splits. What you type in one is also in the others, and undoing works in each. The cursor, the folds and where it is scrolled to are apart. Closing one of these tabs loses nothing, so kod doesn't ask. The splits come back with the tabs.

### Around the text

The path above the text shows the folders, the file, and the function or type the cursor is in. The lines that start what you are in stay at the top as you scroll; click one to go there. Each step of the indentation has a color, and a sign shows where lines end: `↓` for LF and `↵` for CRLF. Each of these can be turned off in the settings.

Language servers also tell what a name is, and it gets the color for that. The other places of the name at the caret are marked.

Click the triangle next to a line to fold what is in it. `Fold All` and `Unfold All` are in the View menu. What can be folded goes by the indentation. Folds are kept with the tabs, and open when the cursor goes into them, such as from a search. In Vim mode, `za`, `zc`, `zo`, `zM` and `zR` do the same.

While you hold `Ctrl`, the name under the pointer is underlined if a click leads somewhere. When there are several places, a panel opens next to the line. `Up` and `Down` choose a place, `Enter` or a double click goes there, and `Esc` closes it. Right click the text for all of this, and for refactoring, call and type hierarchies and git.

Files over 512 KB are drawn without ligatures, which would make them slower. While lines are wrapped or folded, that goes for files over 16 KB. Of a line with more than 10,000 bytes, as in minified files, only the part around the cursor is drawn. Searching, editing and saving still use all of it.

### Run and debug tests

`Run` and `Debug` next to a test or a `main` function run just that. `Run` uses a terminal, and `Debug` the debugger. kod saves the project's files first. This works for Go, Rust, Python (`pytest`), and with `Run` only for JavaScript and TypeScript (`vitest` or `jest` in `node_modules`). The `run` sections of a language's file say what to look for and how to run it.

### Git

In a git repository, bars next to the line numbers and in the minimap show which lines were added (green), changed (blue) or removed (red) since the last commit, or since you last staged the file. The tree colors changed files and shows a letter: `M` modified, `A` added, `U` new to git, `R` renamed, `!` conflict. The status bar shows the branch, and a click on it switches to another or makes a new one.

`Ctrl+Shift+G` shows what is staged, changed and untracked. Click a file to compare it, and use the buttons next to it to stage, unstage or discard it. kod asks before it discards anything, and untracked files go to the trash. `Ctrl+Enter` in the message commits what is staged, or everything if nothing is. `Amend` changes the last commit. The buttons at the top fetch, pull and push. git can't ask for a password here, so use an SSH agent or a credential helper.

`Open Changes` compares a file with what is staged, or shows its last commit if nothing has changed. The arrows, or `Alt+PageUp` and `Alt+PageDown`, go through all commits that changed the file. Each is compared with the version before it, or with the file as it is now.

`Git Graph` shows the commits of all branches. Click one to see its message and all of its changes, with the files on the right, where the one you have scrolled to is marked. Click a file to go to its changes, and double click it to open them in a tab. Drag the lines above and between these parts to resize them. Names of branches and tags that have no room are behind a number such as `+9`: point at it, or click the commit, to see them all. A right click on a commit can cherry-pick or revert it, start a branch there, or rebase the current branch onto it.

`Merge Branch` and `Rebase onto Branch` are in the `Git` menu. When git stops because of conflicts, the panel has buttons to continue, to skip the commit, or to abort. A file with conflicts shows both versions side by side above its text. Take one of them or both, there or in the text, or write something else. `Save and Stage` then tells git that the file is resolved. In a rebase, `Current` is the branch you rebase onto, and `Incoming` is your own commit. `Force Push` replaces the branch on the remote after a rebase, unless it has commits you haven't fetched.

`Interactive Rebase` changes the last commits of the branch. It lists those that are not pushed. To start further back, right click a commit in the graph and choose `Interactive Rebase from Here`. The newest is at the top, as in the graph. Drag a commit by its handle or press `Alt+Up` and `Alt+Down` to move it, and choose what happens to it: `Squash` (`s`) makes it a part of the commit below and joins the messages, `Fixup` (`f`) does so without its message, `Stop` (`e`) pauses there so that you can change it, `Drop` (`d`) removes it, and `Keep` (`p`) leaves it. The message can be changed under the list. Nothing happens before `Start Rebase`. Merges can't be among the commits.

The button next to `Amend` stashes all changes, also new files. The panel lists the stashes: click one to see its files, and use its buttons to bring the changes back or delete it.

The `Git` menu of a right click also stages or discards only the change at the cursor, shows who last changed the line, and opens the line on the site of the remote, such as GitHub. This needs the `git` command, and for files in WSL, git inside WSL.

### WSL

Use kod for Windows to edit files inside WSL. In a WSL terminal, go to the project and run:

```sh
kod .
```

This opens the Windows window. `kod` is a small script next to `kod.exe`. WSL finds it if the folder with both is in your Windows `PATH`. Open a new terminal after changing the `PATH`, or run `wsl --shutdown` if that isn't enough. From this repository, `make install-windows` builds and installs both, without changing the Windows `PATH`.

Or pick the folder under `Linux` in the Open Folder dialog. The status bar shows which distribution you are in. Windows can't follow symbolic links inside WSL. `kod` follows the ones you give it, but links in the file tree don't open.

## Languages

A TOML file describes each language. The [built-in ones](languages) come with kod. To add a language or change one, use `Languages` in the settings, or put a file in `~/.config/kod/languages`, or in `%APPDATA%\kod\languages` on Windows. Changes apply when you save the file in kod. Click the language in the status bar to use another one for the open file.

A file with the name of a built-in one only replaces the settings it contains. For example, `go.toml`:

```toml
indent = { style = "tab", width = 8 }
```

For a language that the highlighter doesn't know, `rule` sections with a regular expression and a color do the same, as in [`gomod.toml`](languages/gomod.toml).

Tabs are always drawn four columns wide.

### Language servers

kod starts the servers in a language's `lsp` setting when you open a file, if they are in your `PATH`. It doesn't install them. For Rust, for example, run `rustup component add rust-analyzer`.

A server's own settings go in `settings`, by section. For example, to fill in the names of the parameters in Go, `go.toml` can have:

```toml
[[lsp]]
command = "gopls"
settings.gopls = { usePlaceholders = true }
```

Types and names of parameters that the server knows are shown in the text, but are not a part of it. `inlay_hints` turns them off. They are not shown while lines are wrapped. In Go, `settings.gopls.hints` in `go.toml` chooses which there are.

Renaming changes open files in the editor, where you can undo it, and writes the others to disk.

The status bar shows the server's name. If it is yellow, the server isn't running, and pointing at it shows why. After installing a server, run `Restart Language Servers` from the command list.

For files in WSL, the servers run inside WSL, so install them there.

### Formatters

`Format File` and `format_on_save` use the `formatter` of a language, and a language server if there is none or it is not installed. `Format Selection` always uses a server. For JavaScript, TypeScript, CSS, HTML, JSON, YAML and Markdown, the formatter is `prettier` from the project's `node_modules`. For Python, it is `ruff`. To use another, put it in the language's file:

```toml
[formatter]
command = "stylua"
args = ["--stdin-filepath", "${file}", "-"]
```

It gets the text as its input and has to write the new one to its output. It only runs in folders you trust.

### Linters

kod runs these on a file when you open and save it, and marks what they find like other problems:

| Language | Linter |
|---|---|
| Go | [`golangci-lint`](https://golangci-lint.run) 2 |
| Rust | `clippy`, through `rust-analyzer` |
| JavaScript, TypeScript, Svelte | `eslint` from the project's `node_modules` |
| Python | `ruff` |
| Shell | `shellcheck` |
| YAML | `yamllint` |

One that is not installed does nothing. One that fails is yellow in the status bar, and pointing at it shows why. To use another, put it in the language's file. `pattern` is a regular expression for one problem, where `file`, `column` and `severity` are optional:

```toml
[[linter]]
command = "mypy"
args = ["--show-column-numbers", "${file}"]
pattern = '^(?P<file>.+?):(?P<line>\d+):(?P<column>\d+): (?P<severity>\w+): (?P<message>.+)$'
```

This replaces the built-in linters of that language. `linter = []` turns them off.

### AI agents

kod has no chat. You can connect your own agent instead, such as Claude Code or OpenCode. It then works in the open window: it reads text that you have not saved yet, uses the language servers that already run, and makes its changes in the editor, where you see them and can undo them.

Turn on `Let AI agents in` in the settings (`agents = true`) and open the folder in kod. Under the setting is a prompt: copy it, paste it to your agent, and it connects itself.

To do it yourself, add `kod mcp` as a local [MCP](https://modelcontextprotocol.io) server:

```sh
claude mcp add --scope user kod -- kod mcp   # Claude Code
opencode mcp add kod --global -- kod mcp     # OpenCode
```

`kod mcp FOLDER` connects to the window of another folder. Several agents can be connected at once. The status bar shows the one that did something last.

An agent can:

- read, edit, create, save, open and close files, and search in them. An edit names the text that it replaces, so it fails if you have changed that text in the meantime.
- see problems, find definitions, uses and symbols, and rename symbols.
- show you things: color text and its background, put a note after a line, select text, open the search, zoom, and show up to four files next to each other. So you can ask it to explain a file, or to make the text larger.
- run commands that only change what the window shows, such as `Fold All` or `Git Graph`.

What an agent changes is marked for a few seconds, with its name. Agents that it starts can work at the same time, each under a name of its own. `Follow Agent` in the View menu, or a click on its name in the status bar, takes you to each change. `Clear Agent's Highlights` removes the colors.

You and the agents undo your own changes: `Ctrl+Z` leaves what an agent did. `Undo Agent's Last Change` in the Edit menu takes that back in the open file. Renaming also changes files that are not open, on the disk, where it can't be undone.

Agents can only use files in the open folder, but not those in `.git`. That includes files such as `.env`. They can't run programs through kod, but language servers and linters can run code from files that an agent saves.

Only programs of your user on this computer can connect.

### Working together

Several people can work on the same files at the same time. This is off until you create or join a room, or turn it on under `Online` in the settings.

1. Open a folder and choose `Create Room` in the Room menu. kod asks whether guests can write or only read.
2. Choose `Copy Invitation` and send the link. Whoever has it can come in.
3. The others choose `Join Room` and paste it, or run `kod join "LINK"`.

You see the cursors and selections of the others, with their names. The button at the right of the title bar is green while you are connected, and yellow while kod is connecting. It opens a panel with the people and their agents: click one to go to where they are. As the owner, you can also remove people there, which changes the link. `Ctrl+Z` only takes back what you have done yourself.

The files stay on the computer of the owner, and so do git, language servers and the terminal. A guest has no copy, and what they write goes into the owner's files. When the room closes, the owner keeps all changes, also those that nobody has saved. If the connection breaks, everybody can go on in the open files, and the changes are merged later.

- Guests see all files of the folder, except those that git ignores and those that often have secrets, such as `.env` or `*.pem`. Look at what is in the folder before you invite somebody.
- Invite only people you trust to write. A language server or a build on your computer can run what they change.
- Guests see images and PDFs, also in Markdown previews.
- Guests see the branch, what has changed, and the past of each file, if the owner trusts the folder. This also shows what was in the files before, such as a password that somebody has deleted from one. Only the owner can commit, stage, switch branches and so on. The graph, the author of a line and links to the web are not there for guests.

`Save a Copy` in the panel puts all files of the room, as they are now, into a new folder on the computer of a guest. It has no git history, and is not connected to the room any more. The hidden files are left out. Large files come in small pieces, so that the others can go on typing in the meantime. The owner can turn this off in the panel, or for new rooms with `room_copies = false`. That only stops this button: whoever can read a file can also copy it.

Commits of the owner name the guests who have changed the files in them, with `Co-authored-by`. This needs their email address, which each guest puts under `Email for commits` in the settings (`commit_email`). Use the one of your GitHub account so that the commit shows up there too. Anybody who can see the commit can see the address, so GitHub also has a `noreply` one for this. The git panel shows who will be named, and you can turn it off for a commit. What agents of a guest write counts for that guest.

Friends don't need a link. If you have an account at `kod.cafe`, add friends by their username, in the room panel while you are in no room, or on its page `Friends`. They have to agree. Then the panel of your room lists them with `Invite`, and the invitation shows up in their kod, where the button in the title bar says so. They have to be signed in there, which happens when somebody creates or joins a room for the first time.

The invitation is encrypted for the computers of your friend, so the server can't read it. kod asks you before it sends one to a computer that is new, and shows its code. To be sure that it belongs to your friend and not to somebody who controls the server, let them read out the code from their panel. Removing somebody changes the link, and the other friends you have invited get the new one by themselves while the room is open.

The panel is also where the owner decides, while the room is open, whether guests can write and what their agents may do.

For a guest with an account, `Writes` or `Reads` beside the name changes that for this person only. kod remembers it for the folder, in `online/writers.json` next to the settings file, so it also holds the next time. It counts from the moment they come in, and no server can change it. Guests without an account can do what everybody can, as nobody can tell whether they are the same person again. So if everybody with the link may enter, somebody who may only read could come back without their account.

#### Agents in a room

Everybody can bring their own [agents](#ai-agents), also several. An agent of a guest reads, edits, creates, saves and searches files in the room through the kod of that guest, so it needs no copy of the project. It can ask the language servers of the room too. Others see it as `Ada / OpenCode` where it has just changed something. If no window has the folder of the agent open, `kod mcp` uses the window that is in a room.

The owner can let these agents only read, or keep them out. The setting `room_agents` has the default for new rooms. It is up to the kod of each guest to keep to this, as nobody can see from afar whether a person or an agent has typed something.

#### Language servers and linters in a room

Guests see problems, completions, types, definitions and uses, and can rename, format and fix, without installing a language server. The servers run on the computer of the owner, beside those of the owner's own window, so a large project needs the memory twice there. They start when a guest opens a file, and stop ten minutes after the last one is closed.

They only run if the owner trusts the folder, as they can run code from it, also what a guest has written. `room_servers = false` turns them off for guests. Guests can't run commands of a server, and don't get to see files outside of the room: a definition in a library, for example, isn't found.

Linters and formatters run there as well, under the same rules. A file is checked when a guest opens it and when it is saved. Guests don't have to install any of these programs, and the owner's settings for languages count.

#### Rooms that stay

`kod host` keeps a room open without a window, such as on a computer that is always on:

```sh
kod host ~/projects/shop
```

It prints the link, which stays the same the next time. Changes are saved a second after somebody has typed, and what other programs change on the disk, such as `git pull`, is merged with what people are writing. When it stops, guests can go on in the files that they have open, and their changes are merged when it is back. `--read-only`, `--agents`, `--no-copies`, `--server`, `--trust` and `--new-link` are its options. Language servers and git only run if you have trusted the folder in a window, or with `--trust`.

Anybody who has the link can come in as long as it runs. On a server with accounts, choose who may enter on its web page, such as under `Rooms` at `kod.cafe`.

`kod host` also prints the address of a page for the browser, such as `http://127.0.0.1:41873/#...`. It shows who is in the room and the link, removes people, and changes what guests may do until `kod host` ends. What you choose for a single account stays. Only the same computer can open it, and only with the whole address. To open it from another one, choose a port and go through SSH: run `kod host --port 4480` there and `ssh -L 4480:127.0.0.1:4480 SERVER` here, and open the address that it has printed. `--no-page` goes without the page.

In a terminal, `kod host --people ~/projects/shop` shows who is in the room that is open, and `kod host --remove Bob ~/projects/shop` removes somebody. That changes the link, also for the next start, so that they can't come back. The others who are in the room stay, but whoever is not there at that moment needs the new link. `--new-link` makes a new room instead, and keeps everybody out who only has the old link. On Windows, run it in WSL, as kod for Windows doesn't write to the terminal.

Everybody in a room needs a kod that understands the others. A newer one works with an older one unless the messages have changed too much. Then kod says who has to update.

#### The server

Messages go through a server, `https://kod.cafe` by default, where you need an account to open a room. You can also run your own. The server can't read the messages: they are encrypted between the people in the room, and the key is in the part of the link after `#`. It sees the addresses of the people, and when and how much they send.

Anyone can run a server. Each release has packages of `kod-server`, and `make build-server` builds it:

```sh
kod-server --listen 127.0.0.1:4455
```

It keeps nothing. Whoever knows its address can open rooms of their own there, unless you say otherwise:

- `--password-file FILE` asks for a password to open a room. Guests still only need the link.
- `--accounts ADDRESS` only lets people in who have an account somewhere, such as at `https://kod.cafe`. [`docs/protocol.md`](docs/protocol.md) says what such a server has to do.

With `--admin-key-file FILE`, whoever has the key in that file can see which rooms are open and how much goes through them, close rooms and remove accounts. They still can't read anything. `kod.cafe` has a page for that, and it works without one too:

```sh
curl -H "Authorization: Bearer $(cat admin.key)" http://127.0.0.1:4455/admin/v1/rooms
```

kod asks for the password when you open a room, or opens your browser to sign in. With accounts, the owner chooses in the panel who may enter: everybody with the link, everybody with an account, friends, or a list of users. On `kod.cafe`, the same setting is under `Rooms`, where you also find your friends. Whoever may not enter any more has to leave. The panel shows the account of each guest behind an `@`, and removing somebody also keeps their account out. For `kod host`, run `kod login` first.

Passwords and accounts are in `online/servers.json` next to the settings file, which only you can read.

Put a web server that has a certificate in front of it. With [Turna](https://github.com/rakunlabs/turna) 0.13.8 or newer, this `turna.yaml` is enough:

```yaml
server:
  entrypoints:
    web:
      address: ":80"
    websecure:
      address: ":443"
  http:
    tls:
      min_version: "1.2"
      acme:
        enabled: true
        email: me@example.com
        domains: [code.example.com]
    middlewares:
      relay:
        service:
          loadbalancer:
            servers:
              - url: http://127.0.0.1:4455
    routers:
      relay:
        entrypoints: [websecure]
        path: /*
        tls: {}
        middlewares: [relay]
```

Then set `online_server = "https://code.example.com"`. Guests don't have to: the link has the address in it.

[`docs/online.md`](docs/online.md) has the plan for what comes next.

### Trust

Some servers and linters run code from the project, such as build scripts. So kod asks whether you trust a folder before it runs servers, formatters, linters, git or a terminal there. If you say no, you can still read and edit the files, and `Restricted` in the status bar lets you change your mind. Trusting a folder includes everything in it. To stop trusting one, remove it from `state.json` next to the settings file.

### Debugging

Open a file of the program and press `F5`. Click beside a line number to set a breakpoint. `Show Breakpoints` in the Debug menu, or their number in the status bar, lists them all: click one to go there, turn it off with its box, or remove it. The panel shows the calls, the variables and what the program prints, and evaluates what you type in it. While the program is stopped, point at a name in the text to see its value. A program can't read what you type yet.

| Language | Needs | Runs |
|---|---|---|
| Go | [`dlv`](https://github.com/go-delve/delve) | The package of the open file |
| Rust | `gdb` 14 or newer, on Linux or in WSL | The open file's program, after `cargo build` |
| C, C++ | `gdb` 14 or newer | A program you choose |
| Python | `pip install debugpy` | The open file |

The `debugger` section of a language's file says how to start it. A project can change this in `.kod/debug.toml`:

```toml
build = { command = "make" }
launch = { program = "${root}/demo", args = ["--verbose"] }
```

`launch` has the debugger's own settings. In it, `${file}`, `${fileDir}`, `${root}` and `${program}` stand for the open file, its folder, the project, and the program that was built or chosen. Any debugger that speaks the [Debug Adapter Protocol](https://microsoft.github.io/debug-adapter-protocol/) works.

## Develop

```sh
make run           # run kod in this folder
make test          # run the tests
make lint          # check formatting and run clippy
make build         # build dist/kod for this system
make build-windows # build dist/kod.exe for Windows, from Linux or WSL
make install-windows # build and install it, with the command kod for WSL
```

Building needs [Zig](https://ziglang.org/download/) 0.17, for the library of the terminal. The first build downloads the source of that library.

`make build-windows` needs `cargo-xwin` (`cargo install --locked cargo-xwin`), LLVM and LLD. The first build downloads the Windows SDK. It doesn't need Zig: `scripts/get-ghostty` downloads the library that Ghostty publishes for Windows. To build on Windows itself, run that script in Git Bash first.

| Crate | Contains |
|---|---|
| `kod` | The window and its state |
| `kod-core` | Files, folders, search and commands |
| `kod-mcp` | The connection to AI agents |
| `kod-lang` | Language files |
| `kod-lsp` | The language server client |
| `kod-dap` | The debugger client |
| `kod-rpc` | Running such programs, also in WSL, and their messages |

[docs/plugins.md](docs/plugins.md) says how the code is kept ready for plugins.

To release, set the version in `Cargo.toml`, commit it with `Cargo.lock`, and push a matching tag such as `v0.1.0`. GitHub Actions builds the binaries and publishes the release.

## License

[MIT](LICENSE)

The default theme, `Kod`, is the `OpenCode` theme with a lighter dark background. The themes are from [OpenCode](https://github.com/anomalyco/opencode), MIT License, Copyright (c) 2025 opencode. The icon in `assets/icon` is made by `scripts/icons.sh`. The terminal library is from [Ghostty](https://github.com/ghostty-org/ghostty), MIT License, Copyright (c) 2024 Mitchell Hashimoto, Ghostty contributors. The font [OpenMono](https://github.com/anomalyco/openmono) is under the [SIL Open Font License](assets/fonts/OpenMono-OFL.txt). So is [Inter](https://github.com/rsms/inter), under [its own copy](assets/fonts/Inter-OFL.txt).
