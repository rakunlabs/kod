# Working together

This is a plan. Only the first step is there: agents on the same computer, see [AI agents](../README.md#ai-agents).

## Ideas

- People and agents are both *participants*. Each has a name, a color, a caret, permissions and its own steps to undo. One person can bring several agents. They are shown under the name of that person, and can do no more than the person can.
- kod has no AI chat. People connect their own agents over MCP.
- Everything online is off until the user turns it on.
- The server only passes messages on. It can't read the code.

## Rooms

Someone makes a room for a project and invites others with a link. The files stay with the owner, and language servers, git and the terminal run there. Guests have no copy: what they write goes into the owner's files.

The part that owns the files is to be separate from the window. Then the same part can run without a window, as `kod host`, on a computer that is always on. A room there stays open when everybody has left.

The owner chooses:

| Setting | Choices | Default |
|---|---|---|
| Where the project is | This editor, a computer with `kod host` | This editor |
| Guests | Can write, only read | Can write |
| Agents | Can write, only read, can't come in | Can write |
| Terminal and running programs | Off, ask, on | Off |
| Saving a copy | On, off | On |
| Joining with an own clone | On, off | Off, comes later |
| Who can join | Everybody with the link, chosen people | With the link |

- Files that git ignores, and those such as `.env`, are not in the room unless the owner adds them.
- Being able to write is not harmless: a language server of the owner can run a build script that a guest has changed. The owner has to be told that.
- Turning off copies only hides the command. Who can read a file can also copy it.
- All work on the same branch. Changing it needs the permission of the owner. Other branches get rooms of their own, each with a git worktree.
- Commits can name the others with `Co-authored-by`.
- If the owner's connection breaks, guests go on in the files that they have open. The changes are merged when it is back.

## Editing the same file

The text becomes a CRDT, which merges changes that are made at the same time. Candidates are `loro` and `yrs`. The editor's text and undo are in Rune's `TextEdit` now, so a trial has to show first:

- that changes from others keep the caret, the selection and the scroll position,
- that undo only takes back one's own changes,
- that this is fast enough in large files.

A CRDT merges text, not meaning. So an agent names the text that it replaces, and its edit fails if that text is not there any more. Agents could also mark a part that they work on.

Carets of others have their names above them. The names are faint until the pointer is near.

## Server

`crates/kod-server` will be a program of its own that anyone can run. The default is `kod.cafe`. The settings get a page `Online` with the address, signing in, a name and a color. Signing in happens in the browser. A server can also work without accounts, only with invitation links.

Messages are encrypted between the participants. The key is in the part of the link after `#`, which browsers don't send. The server sees who is in which room, when, and how much they send.

## Steps

1. Agents on the same computer, over MCP. *Done.*
2. A trial with a CRDT and Rune's text editor, then undo for each participant.
3. The part that owns the files, separate from the window.
4. The server, rooms with invitation links, and carets.
5. Agents in rooms, and permissions.
6. `kod host` and rooms that stay.
7. Accounts on `kod.cafe`.
