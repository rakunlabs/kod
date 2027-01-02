# Changes

What is new in each version of kod, for those who use it. Changes that are not released yet are under `Next`.

## 0.1.0 - 2027-01-02

The first release. kod is at an early stage, so expect things to change.

### Editor

- Syntax highlighting, several cursors, folding, splits, tabs, a minimap, and keys as in Vim or Helix if you like.
- Searching and replacing in files and folders.
- Language servers: completions, problems, fixes, renaming, definitions, inlay hints. Linters and formatters.
- Git: changes, staging, commits, branches, the graph, the past of a file, conflicts and rebases.
- A terminal, and a debugger.
- Previews of Markdown and SVG, images and PDFs.
- Themes, fonts and keyboard shortcuts of your own.

### Together

- Rooms, in which several people work on the same files. The files stay with the owner, and everything is encrypted between the people, so no server can read it.
- The owner decides who may enter, whether guests can write, and that also for a single guest.
- Friends, and invitations to them without a link, encrypted for their computers.
- Guests use the language servers, linters and git of the owner, and need none of their own.
- `kod host` keeps a room open without a window.
- `kod-server` and the accounts of <https://kod.cafe> are open source, so you can run all of it yourself.

### AI agents

- Agents connect to the open window over MCP, and their changes can be undone by themselves.
- Everybody can bring their own agents into a room, and the owner decides what those may do.

### Known limits

- The programs are not signed. Windows warns before the first start, and on macOS you should install with the command in the README.
- On macOS, the page of an invitation can't open kod. Copy the link, and choose `Join Room`.
