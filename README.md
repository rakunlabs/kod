# kod

[![License](https://img.shields.io/github/license/rakunlabs/kod?color=red&style=flat-square)](https://raw.githubusercontent.com/rakunlabs/kod/main/LICENSE)
[![GitHub Workflow Status](https://img.shields.io/github/actions/workflow/status/rakunlabs/kod/ci.yml?branch=main&logo=github&style=flat-square&label=ci)](https://github.com/rakunlabs/kod/actions)
[![Release](https://img.shields.io/github/v/release/rakunlabs/kod?style=flat-square)](https://github.com/rakunlabs/kod/releases/latest)

A code editor written in Rust, drawn on the GPU with [Rune](https://github.com/anomalyco/rune).

![The file tree next to a Rust file](docs/editor.png)

kod is at an early stage. It edits files with syntax highlighting and multiple cursors, and searches files and folders. Language servers and a terminal are still to come.

## Install

On Linux and macOS (x86-64 and arm64):

```sh
curl -fsSL https://raw.githubusercontent.com/rakunlabs/kod/main/install.sh | sh
```

This downloads the [latest release](https://github.com/rakunlabs/kod/releases/latest), checks its SHA-256 checksum and puts `kod` in `~/.local/bin`. Set `KOD_INSTALL_DIR` to use another folder, or `KOD_VERSION` to choose a version.

On Windows, download `kod-windows-x86_64.zip` from the [latest release](https://github.com/rakunlabs/kod/releases/latest) and put `kod.exe` in a folder in your `PATH`.

The Linux binaries need glibc 2.35 or newer.

## Use

```sh
kod .               # a folder
kod . src/main.rs   # a folder and a file in it
```

`Ctrl` is `Cmd` on macOS, except in `Ctrl+Tab` and `Ctrl+G`.

| Key | Does |
|---|---|
| `Ctrl+O` `Ctrl+Shift+O` | Open a file, open a folder |
| `Ctrl+N` | New file |
| `Ctrl+S` `Ctrl+Shift+S` | Save, save as |
| `Ctrl+W` | Close the tab |
| `Ctrl+Tab` `Ctrl+Shift+Tab` | Next tab, previous tab |
| `Ctrl+P` | Go to a file by name |
| `Ctrl+Shift+P` `F1` | Show all commands |
| `Ctrl+F` `F3` `Shift+F3` | Find in the file, next match, previous match |
| `Ctrl+Shift+F` | Search in the folder |
| `Ctrl+G` | Go to a line |
| `Ctrl+/` | Comment or uncomment lines |
| `Ctrl+B` | Show or hide the sidebar |
| `F5` | Refresh the file tree |

The tree and the searches leave out what `.gitignore` excludes. Searches ignore case unless you type a capital letter.

### WSL

Use `kod.exe` on Windows to edit files inside WSL. In a WSL terminal, go to the project and run:

```sh
kod.exe .
```

Or pick the folder under `Linux` in the Open Folder dialog. The status bar shows which distribution you are in. Windows can't follow symbolic links inside WSL, so open the file a link points to instead.

## Languages

A TOML file describes each language. The [built-in ones](languages) come with kod. To add a language or change one, put a file in `~/.config/kod/languages`, or in `%APPDATA%\kod\languages` on Windows, and restart kod.

A file with the name of a built-in one only replaces the settings it contains. For example, `go.toml`:

```toml
indent = { style = "tab", width = 8 }
```

The `lsp` and `formatter` settings are not used yet.

## Develop

```sh
cargo run -- .
cargo test --workspace
cargo clippy --workspace --all-targets
```

| Crate | Contains |
|---|---|
| `kod` | The window and its state |
| `kod-core` | Files, folders, search and commands |
| `kod-lang` | Language files |

To release, set the version in `Cargo.toml`, commit it with `Cargo.lock`, and push a matching tag such as `v0.1.0`. GitHub Actions builds the binaries and publishes the release.

## License

[MIT](LICENSE)
