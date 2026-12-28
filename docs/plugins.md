# Plugins

kod has no plugins yet. This is how the code is kept ready for them.

A plugin will be a folder with a TOML file that says what it adds. The first ones will only contain data, such as languages and themes, so that installing one runs no code. Plugins with code come later. They will run apart from the editor and ask before they use files, programs or the network.

| What a plugin could add | Now | Still needed |
|---|---|---|
| Languages, their colors and servers | TOML files, also from the user's folder, and the settings change them | Reading them from a plugin's folder |
| Linters | A section in the language's TOML file | The same |
| Debuggers | A section in the language's TOML file | The same |
| Buttons that run tests and programs | `run` sections in the language's TOML file | The same |
| Themes | Data in `assets/themes.json` | Reading more of them at startup |
| Commands | Each has a stable id, a title and shortcuts | `Command` is a fixed list, so commands with an id from outside |
| Viewers for other files | `viewer::kind` chooses by extension | A list that can grow |
| Settings | One TOML file, where unknown names are errors, and the window shows the list in `settings/window.rs` | A section for each plugin, and entries from outside |

When adding a feature:

- Put what can be data in a file, and read the built-in version the same way as the user's.
- Make each action a `Command`, and never change the id of one.
- Do slow work in the background, and send the result as a `Message`.
- Keep logic that doesn't draw anything out of the `kod` crate.
