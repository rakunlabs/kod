# Servers and accounts

This is what kod, `kod-server` and a server with accounts such as `kod.cafe` say to each other. Anyone can write another one of each. See [Working together](online.md) for what happens in a room.

## Who does what

| Part | Knows | Does |
|---|---|---|
| The **relay**, `kod-server` | Which rooms are open, and who may be in them if somebody signs that | Passes encrypted messages on. Keeps nothing |
| The **accounts**, such as `kod.cafe` | Users, rooms and who may enter them | Signs people in, and signs tickets for the relay |
| **kod** | The files and the keys of the room | All the rest |

A relay works in one of three ways:

| | Opening a room | Joining one |
|---|---|---|
| Open | Everybody | With the link |
| With a password | With the password | With the link |
| With accounts | With a ticket | With the link, and with a ticket unless the room is for anyone |

The link is always needed, as it has the key of the room after its `#`. Nobody may send that part to a server. So neither the relay nor the accounts can read what is in a room. They can say who somebody is, and kod has to believe them.

## How the relay and the accounts work together

They don't need to talk to each other. kod gets a ticket from the accounts and shows it to the relay, which checks the signature with a public key that it was started with. It is like a cinema: the ticket office sells the ticket, and the person at the door only looks at it.

```mermaid
sequenceDiagram
    participant O as kod of the owner
    participant A as Accounts (kod.cafe)
    participant R as Relay (kod-server)
    participant G as kod of a guest

    O->>R: What do you need? (/.well-known/kod.json)
    R-->>O: Tickets of https://kod.cafe
    O->>A: Sign in, in the browser
    O->>A: Make a room, let Bob in
    O->>A: A ticket for the owner, please
    A-->>O: Ticket, holds for a minute
    O->>R: Open the room, with the ticket
    Note over R: Checks the signature
    O-->>G: Link, for example in a chat
    G->>R: What do you need?
    R-->>G: Tickets of https://kod.cafe
    G->>A: Sign in, then a ticket for this room
    Note over A: May Bob enter?
    A-->>G: Ticket
    G->>R: Join the room, with the ticket
    R->>O: Bob has come, and his account
    O<<->>G: Encrypted messages, through the relay
```

What each of them has to be told:

| | Setting | Why |
|---|---|---|
| Accounts | `ticket_key`, the private key | Signs tickets. Nobody else may have it, also not the relay |
| | `relays`, the addresses of the relays | For which it signs tickets. Without it, the relay has the address of the accounts |
| Relay | `--key`, the public key | Checks tickets. It is no secret |
| | `--accounts`, the address of the accounts | Whose tickets it takes, and where kod signs in |
| | `--address`, its own address | So that a ticket for another relay doesn't work here. Without it, it is the one of the accounts |

They can run on one computer and share an address, or be apart. The README of [kod-cafe](https://github.com/rakunlabs/kod-cafe) shows how to set them up behind one web server.

When something is missing or changes:

- **The accounts are down.** Whoever is connected stays, and nothing changes in the room. Nobody can sign in or connect again until they are back.
- **The relay is down.** All connections break. kod tries again by itself, and gets a new ticket for that. Nothing is lost, as the files are with the owner.
- **Somebody is blocked.** They get no new ticket, and the owner's kod removes them from the room. If the accounts have the [admin key](#administrators) of the relay, they also end the connection there.
- **The key changes.** Start the relay with both public keys, change `ticket_key`, and start the relay without the old key a few minutes later.
- **The clocks differ.** More than half a minute is too much, as tickets hold only for a short time.

## Finding out what a relay needs

`GET /.well-known/kod.json` at the address of the relay, which is the part of a link before `/r/`:

```json
{
  "version": 1,
  "opening": "ticket",
  "accounts": "https://kod.cafe"
}
```

- `version` is that of this document. It only changes when older programs would not work any more. Ignore fields that you don't know.
- `opening` is `anyone`, `password` or `ticket`.
- `accounts` is only there with `ticket`. It is the address of the accounts, without a `/` at its end. It has to be `https`, or `http` on the same computer.

A relay that answers with 404 is an old one, for which `opening` is `anyone`.

An invitation can lead to any relay, and that to any accounts. So kod asks before it opens a page to sign in, shows the address, and never sends the tokens of one address to another.

## The relay

Both connections are WebSockets with binary messages.

| | Address | Headers |
|---|---|---|
| Owner | `/r/ROOM/host?v=1` | `Authorization: Bearer TOKEN`, and `Kod-Password` or `Kod-Ticket` if needed |
| Guest | `/r/ROOM?v=1` | `Kod-Ticket` if there is one |

`TOKEN` is 32 random bytes that only the owner has. `ROOM` is the first 16 bytes of the SHA-256 of those bytes. Both are in Base64 for addresses, without `=`. So nobody else can open the room.

Messages of guests are passed on as they are, up to 65535 bytes. For the owner, each message starts with a byte for its kind and the number of the guest, in four bytes with the highest first:

| Kind | | Followed by |
|---|---|---|
| 0 | A guest has come | Nothing, or who it is: `{"id": "...", "name": "..."}` from the ticket |
| 1 | A message from or to a guest | The message |
| 2 | A guest has left, or is removed by the owner | Nothing |

Instead of a connection, the relay can answer with:

| Status | Reason |
|---|---|
| 401 | The password or the ticket is missing, wrong or too old |
| 403 | The token doesn't belong to the room, or an administrator has closed it |
| 404 | The room is not open |
| 426 | `v` is another version |
| 429 | The room is full |
| 503 | There are too many rooms |

A relay can also answer with 307 and a `Location` such as `https://r2.kod.cafe/r/ROOM`, without the end that says how to connect. Then kod connects there, with a new ticket for that address. It only does so if the host is the same or below the one in the link, and goes back to the first address after a break. `kod-server` doesn't do this yet. It is for several relays behind one address.

The relay looks at a ticket only when somebody connects. Each new connection needs a ticket that still holds.

## Administrators

`kod-server --admin-key-file FILE` turns this on. The file has a key of at least 24 characters, which goes into `Authorization: Bearer KEY`. Without the option, all of it answers with 404. Accounts can use it to show the open rooms, and so can `curl`.

| Request | |
|---|---|
| `GET /admin/v1/rooms` | What is open now |
| `DELETE /admin/v1/rooms/ROOM?seconds=N` | Closes a room, and keeps it closed for that long |
| `DELETE /admin/v1/people/ID?room=ROOM&seconds=N` | Ends the connections of an account, and keeps it out for that long. Without `room`, in all rooms. If it owns a room, that closes |

```json
{
  "version": "0.1.0",
  "rooms": [{
    "room": "6sUPmEmdTVIN9BVN3e2oLQ",
    "owner": { "id": "7", "name": "ada" },
    "since": 1798650000,
    "bytes": 2500000,
    "guests": [{ "account": null, "since": 1798650100 }]
  }]
}
```

- `owner` and `account` come from the tickets, and are `null` without one. `since` is in seconds since 1970, and `bytes` is what was passed on.
- Both `DELETE` requests answer with `{"ended": N}`, the number of rooms or connections. It is fine if there are none.
- Without `seconds`, nobody is kept out, and kod connects again by itself. The most is 30 days. The relay forgets it when it stops, so for good is something for the accounts.
- To take it back, send the same request without `seconds`.
- Administrators can't see what is in a room, what the project is called, or the link.

## Tickets

A ticket is a [JWT](https://www.rfc-editor.org/rfc/rfc7519) that is signed with Ed25519. Its header has `"alg": "EdDSA"`.

| Claim | |
|---|---|
| `iss` | The address of the accounts |
| `aud` | The address of the relay, such as `https://kod.cafe` |
| `sub` | The id of the account, which never changes and is never given to somebody else |
| `name` | The name to show |
| `exp` | When it ends, at most 10 minutes from now. A minute is enough |
| `room` | The room that it is for |
| `role` | `host` or `guest` |
| `anyone` | Only for `host`: `true` lets guests without a ticket in |

The relay knows the public keys from its options, so it doesn't have to ask the accounts. It can have several, which makes it possible to change them.

## Signing in

kod uses [OAuth 2.1](https://datatracker.ietf.org/doc/html/draft-ietf-oauth-v2-1) in the browser of the user, and never sees a password.

1. The accounts have their endpoints at `/.well-known/oauth-authorization-server`.
2. kod is the public client `kod`. It needs no registration and has no secret.
3. It asks for the scope `kod` and the resource `ACCOUNTS/api/kod/v1`, with PKCE (`S256`) and a `state`.
4. The answer goes to `http://127.0.0.1:PORT/callback`. The port is another one each time.
5. kod gets an access token and a refresh token.

## The API of the accounts

All of it is below `ACCOUNTS/api/kod/v1`, takes and gives JSON, and needs `Authorization: Bearer ACCESS_TOKEN`.

| Request | |
|---|---|
| `GET /me` | The user: `{"id", "username", "name"}` |
| `PUT /rooms/ROOM` | Makes a room, or changes who may enter: `{"access": "chosen"}` |
| `GET /rooms/ROOM` | `{"access", "people": [USER], "blocked": [USER]}` |
| `DELETE /rooms/ROOM` | Forgets a room |
| `PUT /rooms/ROOM/people/USERNAME` | Lets somebody in |
| `DELETE /rooms/ROOM/people/USERNAME` | Takes that back |
| `PUT /rooms/ROOM/blocked/ID` | Keeps an account out, whatever `access` says |
| `DELETE /rooms/ROOM/blocked/ID` | Takes that back |
| `POST /tickets` | `{"room", "role", "relay"}` gives `{"ticket"}` |
| `GET /friends` | `{"friends": [USER], "asked": [USER], "waiting": [USER]}`: also who has asked, and who was asked |
| `POST /friends` | Asks somebody: `{"username"}` |
| `PUT /friends/ID` | Accepts what somebody has asked |
| `DELETE /friends/ID` | Refuses, takes a question back, or ends a friendship |
| `GET /friends/ID/keys` | The public keys of the computers of a friend |
| `GET /invitations?key=KEY` | Those that this computer can read: `[{"from": USER, "room", "box"}]`. Also says that the account uses kod on it |
| `DELETE /invitations/ROOM` | Refuses one |
| `PUT /rooms/ROOM/invitations/ID` | Invites a friend: `{"boxes": {KEY: BOX}}`. Lets them in, also if `access` is `chosen` |
| `DELETE /devices/KEY` | Forgets a computer of one's own |

kod and the accounts are not always of the same age. So within `v1`, requests and fields are only added, both sides ignore fields that they don't know, and nothing changes its meaning. Accounts without friends and invitations answer with 404, and kod doesn't show them then. Anything else would be `v2` beside it.

`access` says who gets a ticket for a guest:

| | |
|---|---|
| `anyone` | Every account that is not blocked. The ticket of the owner has `anyone`, so others come in without an account. Then blocking an account doesn't keep a person out |
| `accounts` | Every account that is not blocked |
| `friends` | Friends of the owner, if the accounts have friends |
| `chosen` | Only those in `people` |

- The first account that makes a room owns it. kod does that before there is a link, so nobody else knows its name. Only the owner can see and change it, and get a ticket for `host`.
- The accounts only sign tickets for relays that they know. Otherwise somebody could collect tickets with a relay of their own and use them elsewhere.
- The owner can also change this elsewhere, such as on a web page, so kod asks for it again every few seconds while the room is open. When somebody may not enter any more, the accounts end their connection with the [admin key](#administrators). Without that, it lasts until it breaks.
- What guests may do in the room is not known here. The kod of the owner decides it, also for single accounts.
- Neither the name of the project nor the link is sent.
- Removing somebody from a room for good needs both: blocking the account, and a new secret in the link.

### Invitations

The link has the key of the room in it, so the accounts must not see it. kod encrypts it for each computer of the friend:

- Each computer has a Curve25519 key for each address of accounts. The private one never leaves it. `KEY` is the public one in base64url without `=`.
- `BOX` is one message of `Noise_X_25519_ChaChaPoly_BLAKE2s` in the same form. Its prologue is `kod invitation`, the address of the accounts and the name of the room, each in a line of its own. So it can't be used for anything else, and the friend learns the key that it comes from.
- In it is `{"link", "project"}` as JSON. kod refuses it if the link is for another room.
- The accounts say which keys a friend has, and could lie. So kod asks the user before it encrypts for a key that is new, and says so for an invitation from one. Both show a code: the first 10 bytes of the SHA-256 of the key, in base32.

A request that fails has a fitting status and `{"error": "a_short_name", "message": "What to show to the user"}`. 401 means that the user has to sign in again, 403 that they may not do it, and 404 that there is no such room or user.
