# Working together

This is a plan, of which the first nine steps are there. See [AI agents](../README.md#ai-agents) and [Working together](../README.md#working-together).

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
- A guest can save a copy of the files, see `copies.rs`. *Done.* Turning it off only stops that command. Who can read a file can also copy it.
- All work on the same branch. Changing it needs the permission of the owner. Other branches get rooms of their own, each with a git worktree.
- Commits name the others with `Co-authored-by`, if they have given an email address for it. The room tells the owner who has written something in a file when it is saved, and `helpers.rs` remembers that until the file is committed. *Done.*
- If the owner's connection breaks, guests go on in the files that they have open. The changes are merged when it is back.

## Editing the same file

The text becomes a CRDT, which merges changes that are made at the same time. A trial with Rune's `TextEdit` compared `yrs` 0.28 and `loro` 1.21. Both work, and `yrs` is the choice:

| | `yrs` | `loro` |
|---|---|---|
| 199 random sessions of two people, with undo, end with the same text | Yes | Yes |
| Undo only takes back one's own changes | Yes | Yes |
| Showing a key of somebody else, in 1 MB / 10 MB of text | 0.2 / 5.7 ms | 0.5 / 11 ms |
| Sent for a key | About 20 bytes | About 90 bytes |
| Places in the text | Bytes, as in Rune | Characters in what it reports |
| Packages that it brings, with itself | 40 | 131 |

`loro` keeps the history in less space and can go back in it, which kod doesn't need: git does that.

What the trial showed for kod:

- `TextEdit::amend_text` puts in changes from others and moves the carets. It sees one changed part, so carets between two changes, and selections that start where somebody types, have to be placed by kod from the changes that the CRDT reports.
- It adds those changes to the last step of Rune's own undo. So in a shared file, undo and redo have to come from the CRDT, also for the commands of Vim and Helix, which count Rune's steps.
- A file gets a CRDT when somebody else changes it first. The steps that the user can undo move over.
- Still to try in the window: the scroll position when lines are added above, and input methods while others type.

A CRDT merges text, not meaning. So an agent names the text that it replaces, and its edit fails if that text is not there any more. Agents could also mark a part that they work on.

Carets of others have their names above them. The names are faint until the pointer is near.

## Server

`crates/kod-server` is a program of its own that anyone can run. The default is `kod.cafe`. The settings have a page `Online` with the address, a name and a color. Signing in happens in the browser. A server can also work without accounts, only with invitation links.

Messages are encrypted between the participants. The key is in the part of the link after `#`, which browsers don't send. The server sees who is in which room, when, and how much they send.

- `crates/kod-room` has everything but the window: links, encryption, the connection, and the part that owns the files. `Files` in it is all that touches the disk.
- Each guest has a channel of its own to the owner, with the Noise protocol (`NKpsk0`). The link has the public key of the owner and a secret, so neither the server nor another guest can pretend to be the owner.
- `kod host` keeps the keys of a room in `rooms` in the config folder. It saves by itself, and merges what other programs change on the disk.
- When the room was closed in the meantime, the text has a new history (`Opened::history`). Then changes are merged by comparing texts, see `merge`.
- `servers.rs` runs language servers for guests. It only passes on questions from a list, and neither commands nor names of files outside of the room. A question has a digest of the text that the guest sees, so an answer is never about another text. The same goes for changes that a server offers.
- The windows of guests see to what their agents may do. The owner's side can only see to what the guest as a whole may do.
- Removing somebody changes the secret. Those who stay get the new one.
- `yrs` trusts what it reads, and damaged changes could stop it. So `check.rs` reads each change first, and only lets through what a plain text can have.
- Both sides say which version of the messages they have, and the oldest one that they understand, see `crypt.rs`. New kinds of messages go to the end of their lists.
- The name of a room is the hash of a token that only the owner has, so nobody else can open it on the server.

## Steps

1. Agents on the same computer, over MCP. *Done.*
2. A trial with a CRDT and Rune's text editor. *Done.* Then undo for each participant, first for agents on the same computer. *Done.*
3. The part that owns the files, separate from the window. *Done*, for reading, writing and searching files. The owner's window still has its own language servers and git.
4. The server, rooms with invitation links, and carets. *Done.*
5. Agents in rooms, and permissions. *Done.*
6. `kod host` and rooms that stay. *Done*. `kod host --remove` removes one person, see `host/desk.rs`, and there is a page in the browser for that and for permissions, see `host/page.rs`. Nobody can commit from a window there yet.
7. Language servers for guests. *Done.*
8. Linters and formatters for guests, see `tools.rs`. *Done.*
9. Git to look at, and images, for guests. *Done*, without the graph. See `asks.rs`.
10. Passwords and accounts, see [Servers and accounts](protocol.md). *Done*, see `accounts.rs`. The accounts are in the repository [kod-cafe](https://github.com/rakunlabs/kod-cafe).
11. An API for administrators of `kod-server`, see `admin.rs`. *Done.* `kod.cafe` has a page for it.
12. A test of how much one `kod-server` can take, see below. *Done.*
13. Friends, and invitations that only their computers can read, see `invitations.rs`. *Done.* `kod host` can't send them yet.
14. Several of them behind one address, once one is not enough.

## How much one server can take

`crates/kod-server/examples/load.rs` measures it. In each room, 3 guests send messages of 200 bytes, and the owner passes each on to all of them. The server and all the people were on one computer with 16 threads, and the people needed more of it than the server. So these numbers have no network in them, and a server of its own should do better.

| Rooms | Connections | Messages of each guest | Half within | 99% within | Memory |
|---|---|---|---|---|---|
| 300 | 1200 | 10 a second | 0.9 ms | 2 ms | 24 MB |
| 600 | 2400 | 10 a second | 4 ms | 11 ms | 43 MB |
| 1000 | 4000 | 10 a second | Too much: some arrive late | | 75 MB |
| 4000 | 16000 | 1 a second | 1.5 ms | 4 ms | 235 MB |

`--max-rooms` is 1000 by default, and each connection needs an open file, so raise `ulimit -n` too for more.
