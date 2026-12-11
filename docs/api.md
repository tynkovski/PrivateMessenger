# PrivateMessenger API

Base URL: `http://HOST:PORT` (or `https://...` with `TLS=true`).

## Conventions

- JSON in, JSON out (`content-type: application/json`), except uploads and file downloads.
- IDs are integers. Timestamps are Unix milliseconds (`i64`).
- Authenticated requests send `Authorization: Bearer <access_token>`.
- Access tokens are short-lived; exchange `refresh_token` at `/v1/auth/refresh`.
- Every error has the shape:

```json
{"error":{"code":"bad_request","message":"human readable"}}
```

Codes: `bad_request` (400), `unauthorized` (401), `forbidden` (403),
`not_found` (404), `conflict` (409), `payload_too_large` (413),
`too_many_requests` (429), `unavailable` (503), `internal_error` (500).

Message `ciphertext` is opaque to the server: any non-empty string up to
`MAX_MESSAGE_BYTES` (256 KiB by default) is accepted. Clients should base64 it.

## Meta

| Method | Path | Auth | Description |
|---|---|---|---|
| GET | `/` | no | name, version, status |
| GET | `/health` | no | database ping; 503 when unreachable |
| GET | `/.well-known/messenger` | no | capability document |

Capability document (excerpt):

```json
{
  "rest": {"protocols": ["h2", "http/1.1"], "http3": false, "grpc": false},
  "grpc": null,
  "ws": {"url": "/v1/ws", "ticket_url": "/v1/ws/ticket"},
  "limits": {
    "upload_bytes": 50331648,
    "max_attachments": 10,
    "max_message_bytes": 262144,
    "max_bulk_messages": 10,
    "padding_buckets": [4096, 8192, "..."]
  },
  "reactions": ["❤", "👍", "..."],
  "push": {"enabled": false, "provider": "none", "endpoint": null, "data_only": true},
  "turn": {"enabled": false},
  "e2ee": {"opaque_server": true, "client_crypto_required": true}
}
```

Clients must not hardcode ports, limits or padding buckets — read them here.

## Auth

### POST /v1/auth/register

```json
{
  "username": "alice",
  "password": "correct horse battery",
  "display_name": "Alice",
  "device_id": "phone-uuid",
  "device_name": "Pixel"
}
```

Response `200`:

```json
{
  "access_token": "eyJ...",
  "refresh_token": "base64url...",
  "token_type": "Bearer",
  "expires_in": 3600,
  "device_id": "phone-uuid",
  "user": {"id":1,"username":"alice","display_name":"Alice","bio":null,
           "avatar_id":null,"online":true,"last_seen":null,"created_at":1730000000000,
           "blocked":false,"is_admin":false,"suspended_until":null,
           "privacy":{"avatar":true,"bio":true,"presence":true,
                      "last_seen":true,"read_receipts":true,"search":true},
           "device_id":"phone-uuid"}
}
```

`username` is ASCII `[a-zA-Z0-9_.]`, 3–32 chars, case-insensitive unique.
If `device_id` is omitted the server generates one and returns it.

### POST /v1/auth/login

Same body shape (username, password, optional device_id/device_name).
Wrong credentials → `401`.

### POST /v1/auth/refresh

```json
{"refresh_token": "..."}
```

Rotates the refresh token (one-time use) and returns a new `AuthResponse`.
Replaying a token that was already rotated away revokes the whole session and
returns `401` (refresh-token reuse detection).

### POST /v1/auth/logout

Revokes the current session (access token stops working immediately).

### GET /v1/auth/sessions

```json
[{"id":3,"device_id":"phone-uuid","device_name":"Pixel",
  "created_at":1730000000000,"last_seen":1730000000000,
  "expires_at":1732592000000,"current":true}]
```

### DELETE /v1/auth/sessions/{id}

Revokes one of your sessions.

### POST /v1/auth/sessions/revoke-all?keep_current=true

Revokes all sessions (optionally keeping the current one, default `true`).

Every session is bound to a device; E2EE endpoints use the device from the
access token.

## Users

### GET /v1/users/me

Returns `MeDto` (see register response).

### GET /v1/me/devices

Lists all of the caller's own devices (including ones that have not published
E2EE keys yet), flagging the current one:

```json
[{"device_id":"phone","name":"Pixel","created_at":1730000000000,
  "last_seen":1730003600000,"current":true,"has_keys":true}]
```

`has_keys` is `true` once the device has published E2EE keys and can receive
envelopes. Use this roster to fan out self-envelopes to your own other devices
when sending from one device (multi-device sync). To address other users, use
`GET /v1/e2ee/devices/{user_id}`.

### DELETE /v1/me/devices/{device_id}

Removes one of your **non-current** devices and all of its material (sessions,
E2EE keys, prekeys, sender keys, acks, envelope copies and sealed messages).
Returns `204`; `400` for the current device (use logout instead), `404` if the
device is unknown.

### PUT /v1/me/push-token

Registers (or replaces) the push token/topic of the **current device**. The
device is taken from the access token, so one device can only hold one token.
`provider` must match the server's active backend (`fcm` or `ntfy`).

```json
// FCM
{"provider": "fcm", "token": "<fcm-registration-token>"}

// ntfy topic
{"provider": "ntfy", "token": "my-random-topic"}

// ntfy UnifiedPush endpoint
{"provider": "ntfy", "token": "https://ntfy.example.com/up/..."}
```

Returns `204`. `provider` is optional and defaults to the active backend. An
empty/oversized token, a mismatched provider, or an ntfy endpoint on another
origin is a `400`; when push is disabled (`PUSH_PROVIDER=none`) the endpoint
returns `503`.

### DELETE /v1/me/push-token

Stops push delivery to the current device. Returns `204`. Tokens are also
removed on logout/session revocation when the device has no active sessions, on
device deletion, on account deletion, and when the provider reports the
token/topic as unregistered.

Push payloads are data-only (no message text):

```json
{"type":"message.new","chat_id":"42","message_id":"1001",
 "sender_id":"7","created_at":"1730000000000"}
```

See [push.md](push.md) for the full payload list and Android integration guide.

### PATCH /v1/users/me

```json
{"display_name":"Alice", "bio":"hi", "avatar_id":12}
```

Send `{"clear_avatar": true}` to remove the avatar. `display_name` ≤ 64 chars,
`bio` ≤ 500 chars.

### PUT /v1/users/me/privacy

Any subset of:

```json
{"avatar": true, "bio": true, "presence": true,
 "last_seen": true, "read_receipts": true, "search": true}
```

`search=false` hides the user from `/v1/users/search`. `avatar=false` also
blocks `GET /v1/users/{id}/avatar`. `presence`/`last_seen` hide the respective
fields in `UserDto`.

### GET /v1/users/search?q=ali&limit=20

Returns `UserDto[]`. Only users with `privacy.search=true`; blocked users
(both directions) are excluded.

### GET /v1/users/{id}

Returns `UserDto`, with `bio`, `avatar_id`, `online`, `last_seen` gated by the
target's privacy flags (you always see your own).

### POST /v1/users/{id}/block · DELETE /v1/users/{id}/block

Blocking prevents starting new direct chats and adding the user to groups.
`GET /v1/users/blocks` lists blocked users.

### DELETE /v1/users/me

Soft-deletes the account and revokes all sessions. Refused with `409` while the
user still owns any group (transfer ownership first).

### Avatars

| Method | Path | Description |
|---|---|---|
| GET | `/v1/users/me/avatars` | your gallery, newest first |
| GET | `/v1/users/{id}/avatars` | another user's gallery (privacy- and block-gated) |
| POST | `/v1/users/me/avatars` | multipart `file`; PNG/JPEG → 512×512 JPEG; ≤ 5 MiB; max 20 |
| PUT | `/v1/users/me/avatar` | `{"file_id": 12}` or `{"file_id": null}` to clear |
| DELETE | `/v1/users/me/avatars/{id}` | removes an avatar from the gallery |
| GET | `/v1/users/{id}/avatar` | current avatar bytes (privacy- and block-gated) |

Avatar galleries, the current avatar and avatar files are hidden from users
who blocked you or whom you blocked (both directions), even if `privacy.avatar`
is on.

Uploading a file to the gallery stores it **unassigned**: it becomes the
current avatar only through an explicit `PUT /v1/users/me/avatar`. Group and
channel photos are uploaded separately (`POST /v1/chats/{id}/avatar`) and never
appear in a personal gallery.

Gallery entries persist until removed through
`DELETE /v1/users/me/avatars/{id}`; `messenger gc` only reclaims the gallery of a
soft-deleted account, never the unselected photos of a live user.

## Chats

Chat kinds: `direct`, `group` and `channel`. **Direct chats are not unique per
pair** — every `POST /v1/chats` creates a new chat, as planned in RUST-PLAN.md
§7. A **channel** is a broadcast chat: only the owner and admins create posts,
while subscribers read, react and (when enabled) comment. See [Channels](#channels).

Roles: `owner`, `admin`, `moderator`, `member` (a channel `member` is a
subscriber).

| Action | Allowed roles |
|---|---|
| edit title/avatar | owner, admin |
| delete group/channel | owner |
| add members/subscribers | owner, admin, moderator |
| remove members/subscribers | owner, admin (admins cannot remove admins) |
| pin messages/posts | owner, admin, moderator |
| create channel posts | owner, admin (moderators and members cannot post) |
| create channel comments | any subscriber, when `comments_enabled` |
| change roles / transfer ownership | owner |

### POST /v1/chats

Direct:

```json
{"kind":"direct","member_ids":[2]}
```

Group:

```json
{"kind":"group","title":"Team","member_ids":[2,3]}
```

Channel (public, discoverable via `@username`):

```json
{"kind":"channel","title":"News","username":"news",
 "comments_enabled":true,"member_ids":[2,3]}
```

Groups and channels are capped at `MAX_GROUP_MEMBERS` (default 500) and blocked
users cannot be added. A channel `username` must be 3–32 chars (`[a-z0-9_.]`,
case-insensitive, stored lower-case) and unique; omit it for a private channel
that is joined only by an admin adding subscribers. Returns `201` with a
`ChatDetailDto`:

```json
{
  "id": 7, "kind": "channel", "title": "News", "avatar_id": null,
  "owner_id": 1, "username": "news", "comments_enabled": true,
  "created_at": 1730000000000, "updated_at": 1730000000000,
  "role": "owner", "member_count": 3, "last_message": null,
  "members": [{"user_id":1,"username":"alice","display_name":"Alice",
               "avatar_id":null,"role":"owner","joined_at":1730000000000,
               "online":true}]
}
```

### GET /v1/chats?limit=50&before_ts=&before_id=

Cursor pagination on `(updated_at, id)` descending. Returns `ChatDto[]` with
`last_message` when present.

### GET /v1/chats/{id}

`ChatDetailDto` for members. Non-members get `404`. In a channel the `members`
array is populated only for moderators and above; subscribers get `member_count`
with an empty `members` array.

### POST /v1/chats/{id}/avatar

Multipart `file`; same normalisation as personal avatars (PNG/JPEG → 512×512
JPEG, ≤ 5 MiB). Owner and admins only; direct chats answer `400`. The file is
stored with the `chat_avatar` kind and bound to the chat, so it is **not**
listed in the uploader's `/v1/users/me/avatars` and every member can read it
via `GET /v1/files/{id}` regardless of the uploader's `privacy.avatar`.
Returns `ChatDetailDto` and emits `chat.updated`.

### PATCH /v1/chats/{id}

```json
{"title":"New title", "avatar_id":12}
```

`{"clear_avatar": true}` clears the chat avatar. `avatar_id` still accepts a
file from the caller's personal gallery for older clients; new clients upload
through `POST /v1/chats/{id}/avatar` instead. A group or channel title must
be non-empty. Channel-only settings:

```json
{"username":"news2", "comments_enabled":false}
```

`username` sets/changes the public handle (`409` if taken);
`{"clear_username": true}` removes it and makes the channel private.
`comments_enabled` toggles subscriber comments. Sending any of these fields to a
non-channel chat is a `400`.

### DELETE /v1/chats/{id}

Direct chats: any member may delete. Groups and channels: owner only. Deletes
the chat for everyone and emits `chat.deleted`.

### Members

| Method | Path | Body | Description |
|---|---|---|---|
| GET | `/v1/chats/{id}/members` | | `MemberDto[]`; channels: moderators and above only (`403` for subscribers) |
| POST | `/v1/chats/{id}/members` | `{"user_id":3}` | add to a group |
| DELETE | `/v1/chats/{id}/members/{user_id}` | | remove from a group |
| PUT | `/v1/chats/{id}/members/{user_id}/role` | `{"role":"moderator"}` | owner only; `owner` is rejected (use transfer) |
| POST | `/v1/chats/{id}/leave` | | direct chat → deleted; group/channel owner must transfer first (`409`) |
| POST | `/v1/chats/{id}/transfer` | `{"user_id":3}` | owner → admin, target → owner |
| POST | `/v1/chats/{id}/members/{user_id}/mute` | `{"expires_at": null \| 1730000000000}` | mute (moderator+); `null` = indefinite |
| DELETE | `/v1/chats/{id}/members/{user_id}/mute` | | lift the mute |

### Mutes

A mute is per-member and time-limited. `expires_at` is Unix milliseconds; `null`
means an indefinite mute. Only members ranked **below** the caller can be muted
(`owner > admin > moderator > member`), moderators and above may mute, and you
cannot mute yourself. Direct chats do not support muting.

While muted a member can still read, react-remove, delete their own messages,
ack and pin (if their role allows), but cannot:

- send messages, channel posts or comments (including attachments),
- edit messages,
- add reactions,
- send `typing` frames over the WebSocket.

`MemberDto.muted` is `true` while the mute is active. `MemberDto.muted_until`
carries the deadline for a finite mute and is `null` when the member is not
muted **or** the mute is indefinite. An already-passed deadline is treated as
unmuted at request time, so no background job is needed to lift it.
`messenger gc` clears stale deadlines. Changes emit `chat.member_muted` with
`muted` and a nullable `muted_until` (indefinite mutes are `muted: true` with a
`null` deadline).

## Channels

Channels reuse the chat membership and role model. A `member` is a subscriber.
`moderator` can moderate (delete) comments and pin posts but cannot create
posts; `admin` and `owner` can post.

### Public discovery and joining

| Method | Path | Description |
|---|---|---|
| GET | `/v1/channels/{username}` | `ChannelInfoDto` for a public channel (`404` if none) |
| POST | `/v1/channels/{username}/join` | subscribe the caller; idempotent; returns `ChatDetailDto` |

`ChannelInfoDto`:

```json
{"id":7,"title":"News","username":"news","avatar_id":null,"owner_id":1,
 "created_at":1730000000000,"member_count":3,"comments_enabled":true,
 "is_member":false}
```

Private channels have no username; an admin adds subscribers with
`POST /v1/chats/{id}/members`.

### Posts and comments

- A **post** is a top-level message in the channel (`comment_on` is `null`).
  Only owner/admin may create one. A post may reply to one or more other posts
  via `reply_to` (a list of post ids, threaded posts).
- A **comment** is a message with `comment_on = <post_id>`; any subscriber may
  create one while `comments_enabled` is true. `reply_to` may list several
  comments in the same thread (and/or the post itself).
- Reactions work on posts and comments alike.
- `MessageDto.comment_count` on a post is the number of non-deleted comments;
  it is `0` for comments.
- Chat mutes (see [Mutes](#mutes)) apply to comments and to posts by a muted
  admin alike.

The normal message routes create posts; two channel-specific routes handle
comments:

| Method | Path | Description |
|---|---|---|
| GET | `/v1/chats/{id}/messages` | post feed (comments excluded) |
| GET | `/v1/chats/{id}/messages/{post_id}/comments` | paginated comments for a post |
| POST | `/v1/chats/{id}/messages/{post_id}/comments` | create one comment |
| POST | `/v1/chats/{id}/messages` | create posts, or comments via `comment_on` |

The comment `POST` body is a single message object:

```json
{"client_id":"uuid-c1",
 "reply_to":[],
 "envelopes":[{"recipient_user_id":2,"device_id":"phone","ciphertext":"base64"}],
 "content_type":"text","attachment_ids":[]}
```

Comments are paginated like the message feed (`limit`, `before`, `after`).
Because the relay is E2EE, a subscriber only sees posts/comments created after
they joined (their devices have no ciphertext envelopes for older history).

## Guilds (Discord-style servers)

A guild is a container of **named channels** with its own membership and roles
(Discord "server"). Two channel kinds exist:

| kind | description |
|---|---|
| `text` | named channel backed by a group chat; messages, reactions, pins and E2EE reuse `/v1/chats/{chat_id}/...` |
| `voice` | named voice room; no message storage, ephemeral in-memory roster, WebSocket signalling (media over WebRTC/TURN) |

Guild roles reuse `owner`/`admin`/`moderator`/`member`: owner/admin manage
channels and members, only the owner changes roles/transfers/deletes, and the
roles are mirrored onto each text channel's backing chat.

### Endpoints

| Method | Path | Description |
|---|---|---|
| GET | `/v1/guilds` | guilds you belong to (`GuildDto[]`) |
| POST | `/v1/guilds` | `{"name":"Devs"}` → `201` + `GuildDetailDto` |
| GET | `/v1/guilds/{id}` | `GuildDetailDto` (members only; `404` otherwise) |
| PATCH | `/v1/guilds/{id}` | rename (owner/admin) |
| DELETE | `/v1/guilds/{id}` | owner only |
| GET | `/v1/guilds/{id}/members` | `GuildMemberDto[]` |
| POST | `/v1/guilds/{id}/members` | `{"user_id":2}` (owner/admin) |
| DELETE | `/v1/guilds/{id}/members/{user_id}` | remove (owner; admin cannot remove an admin) |
| POST | `/v1/guilds/{id}/members/{user_id}/kick` | kick (owner/admin; no ban) |
| PUT | `/v1/guilds/{id}/members/{user_id}/role` | `{"role":"moderator"}` (owner only) |
| POST | `/v1/guilds/{id}/members/{user_id}/mute` | `{"expires_at": null \| 1730000000000}` | guild-wide mute (moderator+) |
| DELETE | `/v1/guilds/{id}/members/{user_id}/mute` | | lift the guild mute |
| GET | `/v1/guilds/{id}/bans` | | effective bans (`GuildBanDto[]`) |
| POST | `/v1/guilds/{id}/bans` | `{"user_id":2,"expires_at":null,"reason":"spam"}` | ban + remove |
| DELETE | `/v1/guilds/{id}/bans/{user_id}` | | unban |
| POST | `/v1/guilds/{id}/leave` | leave; owner must transfer first (`409`) |
| POST | `/v1/guilds/{id}/transfer` | `{"user_id":2}` (owner only) |
| POST | `/v1/guilds/{id}/channels` | `{"name":"general","kind":"text"}` or `kind:"voice"` |
| PATCH | `/v1/guilds/{id}/channels/{channel_id}` | rename (`name`) / reorder (`position`) |
| DELETE | `/v1/guilds/{id}/channels/{channel_id}` | delete a channel |
| GET | `/v1/guilds/{id}/channels/{channel_id}/voice` | voice roster |
| POST | `/v1/guilds/{id}/channels/{channel_id}/voice/join` | join voice |
| POST | `/v1/guilds/{id}/channels/{channel_id}/voice/leave` | leave voice |
| PUT | `/v1/guilds/{id}/channels/{channel_id}/voice/{user_id}/mute` | `{"muted":true}` — self or moderator+ |
| PUT | `/v1/guilds/{id}/channels/{channel_id}/voice/{user_id}/deafen` | `{"deafened":true}` — self or moderator+ |

`GuildDetailDto` (flattened `GuildDto`):

```json
{
  "id": 7, "name": "Devs", "owner_id": 1, "role": "owner",
  "member_count": 3, "channel_count": 2,
  "created_at": 1730000000000, "updated_at": 1730000000000,
  "channels": [
    {"id":10,"guild_id":7,"name":"general","kind":"text",
     "position":0,"chat_id":42,"created_at":1730000000000},
    {"id":11,"guild_id":7,"name":"Voice Lounge","kind":"voice",
     "position":1,"chat_id":null,"created_at":1730000000000}
  ],
  "members": [{"user_id":1,"username":"alice","display_name":"Alice",
               "avatar_id":null,"role":"owner","joined_at":1730000000000,
               "online":true}],
  "voice": [{"channel_id":11,"participants":[]}]
}
```

**Text channels** expose their `chat_id`; use the normal chat/message endpoints
for them. Those backing chats are hidden from `GET /v1/chats` and reject direct
membership/title changes (`403`) — manage them through the guild. Membership and
roles stay in sync automatically.

**Voice channels** keep a roster keyed by `(guild, user)`, so a user is in at
most one voice channel per guild; joining another one emits `voice.left` for the
old channel. Joining returns the current roster plus TURN credentials (or
`null` when TURN is not configured):

```json
{"channel_id":11,
 "participants":[{"user_id":2,"username":"bob","display_name":"Bob",
                   "avatar_id":null,"device_pk":9,"joined_at":1730000000000,
                   "muted":false}],
 "turn":{"urls":["turn:example.org:3478"],"username":"...","credential":"...","ttl":3600}}
```

Media is WebRTC; signalling uses the existing WS `call.*` frames with
`to_user_id`, which are now authorised for users sharing either a chat **or a
guild**. Realtime events: `guild.created/updated/deleted`,
`guild.member_added/removed/role_changed/ownership_transferred/member_muted/member_banned/member_unbanned`,
`guild.channel_created/updated/deleted`, `voice.joined`, `voice.left`,
`voice.updated`.

**Guild mutes** use the same rules and `expires_at` semantics as chat mutes. A
guild mute is stored on `guild_members` and mirrored onto every backing text
channel (and copied into channels created later), so it blocks messages and
comments through the normal write checks. It does **not** affect voice; use the
voice mute endpoint instead. `GuildMemberDto.muted` / `muted_until` expose the
state and changes emit `guild.member_muted`.

**Kicks and bans.** `POST .../members/{user_id}/kick` (and the older
`DELETE .../members/{user_id}`) removes a member without banning them; an admin
cannot kick an admin, and the owner cannot be kicked. Bans live in
`guild_bans`: `POST /v1/guilds/{id}/bans` removes the user (if a member) and
blocks `POST /v1/guilds/{id}/members` until the ban is lifted or expires. A
`null` `expires_at` is an indefinite ban; a timestamp is checked at request time
and `messenger gc` purges expired rows. Only owner/admin may ban, admins cannot
ban admins, and the owner cannot be banned. `GET .../bans` returns only effective
bans; `DELETE .../bans/{user_id}` unbans. Events: `guild.member_banned` and
`guild.member_unbanned`.

**Voice mute** and **deafen** are ephemeral and separate from the text mute. A
participant may mute (microphone) or deafen (incoming audio) themselves (body
`{"muted":true|false}` / `{"deafened":true|false}`), and a moderator+ may
server-mute/server-deafen lower-ranked participants. A server-controlled toggle
cannot be lifted by the target. The roster is returned by the join/roster calls
and each toggle emits `voice.updated` with the participant (including `muted_by`
and `deafened_by`).

## Messages

### POST /v1/chats/{id}/messages

Bulk create (1..=`max_bulk_messages`). Every message is delivered per device:
the client encrypts separately for each target device (Signal sessions are per
device pair) and sends `envelopes`:

```json
{"messages":[
  {"client_id":"uuid-1",
   "envelopes":[
     {"recipient_user_id":2,"device_id":"phone","ciphertext":"base64"},
     {"recipient_user_id":2,"device_id":"tablet","ciphertext":"base64"}
   ],
   "content_type":"text","sender_key_id":"group-key-1",
   "reply_to":[41,40],"attachment_ids":[9]}
]}
```

- `envelopes` must be non-empty; each entry is one opaque `ciphertext` for one
  device. `content_type` is `[a-zA-Z0-9._-]{1,32}` (default `text`).
- Every recipient must be a chat member and the addressed device must exist;
  duplicate `(recipient_user_id, device_id)` pairs are rejected.
- A message is visible to a device only if it was addressed to that device. It
  does not appear in another device's history or pending queue. Include an
  envelope for each of your **own other devices** if you want them to receive
  it; the originating device already has the message and is skipped on the
  WebSocket push. Group messages that use sender keys can put the same
  ciphertext in every envelope.
- `MessageDto.ciphertext` in every response is the ciphertext for the calling
  device.
- `MessageDto.sender_device_id` is the external `device_id` of the device that
  created the message. Recipients use it to address the sender's Signal session
  when decrypting, instead of guessing among the sender's devices. It is `null`
  for messages created before the field existed and for messages whose authoring
  device was later deleted, so clients must keep a fallback that tries every
  device of `sender_id`. A chunked retry with the same `client_id` never changes
  it.
- `(chat_id, client_id)` is unique: retries return the existing message and do
  not broadcast twice. Repeating the POST with the same `client_id` **appends**
  envelopes to the same message, so a large group can be delivered in chunks
  (up to 1000 envelopes per request); only newly added devices are pushed.
- `reply_to` is a list of live messages this message replies to (at most
  `MAX_REPLY_TARGETS`, currently 256); each must be in the same chat and visible
  to you (not older than your group join time). In a channel, a post may reply
  to posts; comments reply within their thread. `MessageDto.reply_to` returns
  the full list in reply order.
- In a channel, top-level messages require the owner/admin role; set
  `comment_on` to `<post_id>` to create a comment instead (any subscriber, when
  comments are enabled). `comment_on` is rejected on direct/group chats.
- Attachments must be your own uploads; a file can be bound to one chat only.

Response: `{"messages":[MessageDto...],"has_more":false}`.

Every `MessageDto` carries `status`:

| Status | Meaning |
|---|---|
| `sent` | stored by the server |
| `delivered` | every recipient user acknowledged at least one device |
| `read` | every recipient user sent a read receipt |

`status` is `null` for messages sent by someone else and for deleted
messages. In groups and channels it is the **minimum across recipients**
(`read` only when everyone read, otherwise `delivered` only when everyone
delivered). Recipients are counted per user, so one device is enough; the
sender's own envelopes are never counted.

### GET /v1/chats/{id}/messages

Query: `limit` (default 50, max 100) and **either** `before=<id>` (older page)
**or** `after=<id>` (newer page). Results are ascending by id. In group and
channel chats, results start at your join time; history from before you joined
is not returned. For channels this endpoint returns the **post feed only** —
comments are fetched from `/messages/{post_id}/comments`. Deleted messages
are tombstones: `deleted_at` set, `ciphertext` empty, attachments/reactions
omitted. A message is returned only to the devices it was addressed to, with
that device's `ciphertext`.

```json
{"messages":[...],"has_more":true}
```

### PATCH /v1/messages/{id}

```json
{"envelopes":[{"recipient_user_id":2,"device_id":"phone","ciphertext":"base64"}],
 "content_type":"text","sender_key_id":null}
```

Sender only; sets `edited_at`. Editing replaces the whole `envelopes` set,
mirroring the send request.

### DELETE /v1/messages/{id}

Sender or moderator/admin/owner. Soft-deletes and broadcasts `message.deleted`.

### POST /v1/messages/{id}/pin · DELETE /v1/messages/{id}/pin

Moderator and above. Pins appear in `GET /v1/chats/{id}/pins` (max 100).

### POST /v1/messages/receipts

Batched delivery/read acknowledgements for the **current device**:

```json
{"delivered":[41,42],"read":[41]}
```

- `delivered` marks messages that reached this device.
- `read` marks messages as read and implies delivery.
- Returns `204`. At most 500 ids per request. Every id is validated against
your visible history first, so an unknown id rejects the whole batch (`404`)
and nothing is applied.
- When your `privacy.read_receipts` is `false`, `read` ids are downgraded to
plain `delivered` and are never exposed to senders.
- Each status transition pushes `message.receipt` to the message author over
WebSocket (all of their devices).

### POST /v1/messages/{id}/ack

Marks a message delivered for the **current device**; consumed by the E2EE
pending queue. Equivalent to `POST /v1/messages/receipts` with
`{"delivered":[id]}`.

Message-scoped actions (`edit`, `delete`, `pin`/`unpin`, `ack`, `receipts`,
`reply_to` and reactions) treat messages from before your group/channel join
time as missing (`404`), just like the message list does. In channels, only
posts can be pinned; pin a comment returns `400`.

## Reactions

| Method | Path | Description |
|---|---|---|
| GET | `/v1/messages/{id}/reactions` | `{message_id, reactions:[{emoji, users:[ids]}]}` |
| PUT | `/v1/messages/{id}/reactions/{emoji}` | add your reaction |
| DELETE | `/v1/messages/{id}/reactions/{emoji}` | remove it |

`{emoji}` is percent-encoded. Only the 16 emoji from the capability document
are accepted; `❤️` (U+2764 U+FE0F) is normalised to `❤`, everything else is
`400`. Reactions apply to any message, including channel posts and comments.
Reactions on messages from before your group/channel join time return `404`.

## Files

### POST /v1/files

Multipart form:

- `file` (required) — streamed to disk; the limit (48 MiB by default) applies to
  the bytes the client sends, i.e. **after client-side padding**. The bytes are
  spooled to a temp file and only finalised once membership and quota checks
  pass, so a rejected upload leaves nothing behind.
- `chat_id` (optional) — if present you must be a member.

Uploads are rate-limited per user (`RATE_LIMIT_UPLOAD_PER_HOUR`) and capped by a
per-user storage quota (`MAX_STORAGE_BYTES_PER_USER`). `original_name` (≤ 255
chars) and `content_type` are sanitised. Run `messenger gc` to delete files that
no longer have a referrer: unreferenced attachments, replaced chat photos, and
the galleries of deleted accounts. Personal gallery entries are kept until
deleted through `/v1/users/me/avatars/{id}`.

Response `200`: `{"id":9,"kind":"attachment","content_type":"...","size":123,"original_name":"x.bin","url":"/v1/files/9","created_at":1730000000000}`.

`created_at` is the upload time in Unix milliseconds (also returned by the avatar
gallery endpoints, so clients can show when each avatar was posted).

### GET /v1/files/{id}

Owner, or a member of the file's chat. Personal avatars (`kind=avatar`) are
visible according to the owner's `privacy.avatar` and are hidden when either
side has blocked the other. Group and channel photos (`kind=chat_avatar`) are
readable by any member of their chat regardless of the uploader's privacy.
Otherwise `404`.

## E2EE

The server relays opaque envelopes; all cryptography is client-side.

### PUT /v1/e2ee/keys

```json
{
  "identity_key": "base64 (32 or 33 bytes)",
  "registration_id": 42,
  "signed_prekey_id": 7,
  "signed_prekey": "base64 (32 bytes)",
  "signed_prekey_signature": "base64 (64 bytes)",
  "kyber_prekey_id": 9,
  "kyber_prekey": "base64 (1000-2000 bytes; Kyber1024 ~1569)",
  "kyber_prekey_signature": "base64 (64 bytes)",
  "one_time_prekeys": [{"id": 1, "public_key": "base64 (32 bytes)"}]
}
```

Keys are bound to the device of the current session. Up to 1000 one-time
prekeys per request; ids must be non-negative.

The three `kyber_*` fields are optional and must be provided together (or
omitted together). They carry the **PQXDH** Kyber prekey that modern libsignal
clients require to build a `PreKeyBundle`; clients that only publish EC keys
keep working for EC-only peers.

### GET /v1/e2ee/prekeys/count

Remaining one-time prekeys for the calling device, so clients know when to top
up with `PUT /v1/e2ee/keys`:

```json
{"device_id":"phone","count":42}
```

### GET /v1/e2ee/devices/{user_id}

Returns published device keys (no one-time prekeys). You may read your own
devices, or those of a user you share a chat with; everyone else gets `403`.

```json
[{"user_id":1,"device_id":"phone","registration_id":42,
  "identity_key":"...","signed_prekey_id":7,
  "signed_prekey":"...","signed_prekey_signature":"...",
  "kyber_prekey_id":9,"kyber_prekey":"...","kyber_prekey_signature":"..."}]
```

### GET /v1/e2ee/bundle/{user_id}?device_id=phone

Returns the bundle (EC + Kyber prekeys) and **consumes** one one-time prekey (it
is deleted). When the pool is empty, `one_time_prekey` is `null`. If the device
published a Kyber prekey, `kyber_prekey`/`kyber_prekey_signature` are present.

### Sender keys (groups)

```http
PUT /v1/e2ee/chats/{chat_id}/sender-keys
```

```json
{"sender_device_id":"phone","distributions":[
  {"recipient_user_id":2,"recipient_device_id":"bob-phone","blob":"base64"}
]}
```

Recipients must be chat members; at most 1000 distributions. `sender_device_id`
must match the device of the calling session. The `GET` below requires
`device_id` to match the calling session's device; a mismatched device gets
`403`.

```http
GET /v1/e2ee/chats/{chat_id}/sender-keys?device_id=phone
```

```json
{"chat_id":7,"sender_keys":[
  {"sender_user_id":1,"sender_device_id":"phone","blob":"base64"}
]}
```

### Pending queue

`GET /v1/e2ee/pending?limit=100` — messages from others in your chats that this
**device** has not acked yet, ascending. Ack each via
`POST /v1/messages/{id}/ack`; the row disappears once every active device acked.

Client-side, ratchet sessions are keyed by the peer device (Signal sessions are
per `(identity, device)`, not per chat), so deleting one chat does not break the
others.

## Sealed sender

Signal-style anonymous delivery. The relay learns **neither the sender nor the
conversation** for sealed messages: it only knows the recipient user/device and
sizes/timestamps. This is separate from the authenticated chat API above; a
client may use either path.

### Model

- A user derives a 32-byte **unidentified access key** from a shared profile key
  and publishes only its `SHA-256` digest with `PUT /v1/sealed/access-key`.
- Anyone who holds the access key (it is shared out-of-band by clients, as in
  Signal) may submit opaque envelopes, with no bearer token.
- The server never stores a `sender_id` or `chat_id` for sealed messages. Chat
  association lives *inside* the encrypted envelope.
- The recipient validates the sender via a server-signed **sender certificate**
  that was sealed inside the envelope, then processes the inner Signal message.

### Certificate chain

Clients pin `root_public_key` (`GET /v1/sealed/root-key`) and verify:

```text
root key ──signs──> ServerCertificate { validity, signer_public_key }
                        └──signs──> SenderCertificate {
                                       sender_user_id, device_id,
                                       identity_key, expires_at }
```

Binary layout (big-endian, `[n]` = raw bytes):

```text
ServerCertificate = 0x01 | 0x02 | not_before:i64 | not_after:i64 |
                    signer_public_key:[32] | sig_root:[64]

SenderCertificate = 0x01 | 0x01 | server_cert_len:u32 | server_cert |
                    sender_user_id:i64 | device_id_len:u16 | device_id |
                    identity_key_len:u16 | identity_key | expires_at:i64 |
                    sig_signer:[64]
```

Signatures are Ed25519 over every preceding byte. The keys are derived from the
deployment `SECRET_KEY`; rotating it invalidates the chain (clients re-pin).

### GET /v1/sealed/root-key

Public pin:

```json
{"root_public_key":"base64"}
```

### PUT /v1/sealed/access-key · DELETE

Authenticated. Publishes the digest (the key itself is not stored) or disables
inbound sealed delivery. Body is `{"access_key":"base64(32 bytes)"}`; returns
`204`.

### GET /v1/sealed/sender-certificate

Authenticated. Requires published E2EE keys. Returns a short-lived certificate
bound to the caller's user id, session device and identity key:

```json
{"certificate":"base64","root_public_key":"base64","expires_at":1730003600000}
```

### POST /v1/sealed/messages

Anonymous (no `Authorization`). Authorised solely by the recipient's access key:

```json
{
  "recipient_user_id": 2,
  "access_key": "base64(32 bytes)",
  "envelopes": [
    {"device_id":"phone","client_id":"c1",
     "content_type":"sealed.signal.v1","ciphertext":"base64"}
  ]
}
```

Each envelope is sealed by the sender to one recipient device's identity key.
`client_id` makes submission idempotent per device. Returns `202 Accepted`.
Live devices receive a `sealed.new` WebSocket frame:
`{"type":"sealed.new","message":{...}}`. Rate-limited per client IP.

### GET /v1/sealed/messages/pending?limit=100

Authenticated. Undelivered envelopes for the caller's **device**, ascending:

```json
{"messages":[{"id":1,"device_id":"phone","client_id":"c1",
  "content_type":"sealed.signal.v1","ciphertext":"base64",
  "created_at":1730003600000}],"has_more":false}
```

### POST /v1/sealed/messages/{id}/ack

Authenticated. Removes the envelope from the queue (`204`); idempotent.

> Limitations: membership/block enforcement cannot run on the sealed path (the
> server does not see the sender), so recipients must validate the sender
> certificate and drop unwanted messages client-side. Attachments are not
> sealed; keep them out of sealed envelopes.

## Calls

`GET /v1/calls/turn-credentials`:

```json
{"urls":["turn:host:3478"],"username":"1730003600:1",
 "credential":"base64(HMAC-SHA1(secret, username))","ttl":3600}
```

`503` when TURN is not configured. Signalling is relayed over WebSocket frames
whose type starts with `call.` (add `to_user_id`; the server adds
`from_user_id`).

## Admin

Requires `is_admin=true`. The bootstrap admin is created from
`DEFAULT_ADMIN_USERNAME` / `DEFAULT_ADMIN_PASSWORD` **only when no such account
exists**; an existing account is never silently promoted (set
`BOOTSTRAP_FORCE_PROMOTE=true` to opt in). Names listed in `ADMIN_USERNAMES`
are **reserved**: `/v1/auth/register` rejects them, and admin rights are granted
only through the bootstrap account or `PUT /v1/admin/users/{id}/admin` — never
by whoever registers the name first.

| Method | Path | Body | Description |
|---|---|---|---|
| GET | `/v1/admin/users?query=&limit=` | | list users |
| POST | `/v1/admin/users/{id}/suspend` | `{"until": 1730000000000}` or `{"until": null}` | suspend (null = forever); revokes sessions |
| POST | `/v1/admin/users/{id}/unsuspend` | | lift suspension |
| PUT | `/v1/admin/users/{id}/admin` | `{"is_admin": true}` | grant/revoke app admin |
| DELETE | `/v1/admin/users/{id}` | | soft-delete (blocked while owning groups) |

## WebSocket

WebSocket handshakes use a short-lived one-time ticket:

```http
POST /v1/ws/ticket
Authorization: Bearer <access_token>
```

```json
{"ticket": "...", "expires_in": 60}
```

Then connect to `/v1/ws?ticket=<ticket>`. The ticket is consumed on use and
expires after 60 seconds. Access tokens in the query string are rejected;
non-browser clients may instead send `Authorization: Bearer <access_token>` on
the upgrade request. The connection is bound to your user; all your devices
receive events.

Connections are capped per user (`WS_MAX_CONNECTIONS_PER_USER`) and globally
(`WS_MAX_CONNECTIONS_TOTAL`); the upgrade itself is rate-limited. A connection
with no inbound frame for `WS_IDLE_TIMEOUT_SECONDS` (default 120 s) is closed,
and inbound frames are rate-limited (`RATE_LIMIT_WS_FRAMES_PER_MIN`). Outgoing
frames use a bounded queue, so a client that stops reading is disconnected
rather than consuming unbounded memory. `subscribe` only reports back the
requested chats you are actually a member of.

Client frames:

```json
{"type":"ping"}
{"type":"subscribe","chat_ids":[1,2]}
{"type":"typing","chat_id":1}
{"type":"call.offer","to_user_id":2,"payload":{}}
```

Any `call.*` type is relayed to `to_user_id` with `from_user_id` added.

`presence.updated` is emitted only on transitions — when a user's first
connection opens (`online: true`) or their last one closes (`online: false`) —
and is delivered only to users who share a chat or guild with them. It is
suppressed when the user's `privacy.presence` flag is off, so it never exposes
more than the HTTP DTOs do.

Server frames:

| Type | Payload |
|---|---|
| `message.new` | `message` (single) or `messages` (bulk) |
| `message.edited` | `message` |
| `message.deleted` | `chat_id`, `message_id` |
| `message.pinned` | `chat_id`, `message_id`, `pinned` |
| `message.receipt` | `chat_id`, `message_id`, `status` (`sent`/`delivered`/`read`) |
| `reaction.updated` | `chat_id`, `message_id`, `reactions` |
| `chat.created` | `chat` (same as `GET /v1/chats/{id}`, including `members` and the viewer's `role`) |
| `chat.updated` | `chat_id`, `title`, `avatar_id` |
| `chat.deleted` | `chat_id` |
| `chat.member_added` | `chat_id`, `member` |
| `chat.member_removed` | `chat_id`, `user_id` |
| `chat.role_changed` | `chat_id`, `user_id`, `role` |
| `chat.ownership_transferred` | `chat_id`, `owner_id` |
| `sealed.new` | `message` (opaque sealed envelope, no sender) |
| `presence.updated` | `user_id`, `online` |
| `typing` | `chat_id`, `user_id` |
| `subscribed` | `chat_ids` |
| `pong` | `t` |
| `error` | `code`, `message` |

`chat.created` is sent once, right after `POST /v1/chats`, to every member
except the creator. It is delivered only to online connections (events are not
buffered; offline members pick the chat up from `GET /v1/chats` when they
reconnect). The payload is the full `ChatDetailDto`, so `members`, `role`,
`member_count`, `owner_id`, `created_at` and `updated_at` are already present
and the client can render the chat without a follow-up fetch.

On graceful shutdown the server closes connections with code `1001`.

## Limits (defaults)

| Setting | Default |
|---|---|
| `MAX_UPLOAD_BYTES` | 50 331 648 (48 MiB) |
| `MAX_AVATAR_BYTES` | 5 242 880 (5 MiB) |
| `MAX_ATTACHMENTS_PER_MESSAGE` | 10 |
| `MAX_MESSAGE_BYTES` | 262 144 |
| `MAX_BULK_MESSAGES` | 10 |
| `MAX_GROUP_MEMBERS` | 500 |
| `MAX_STORAGE_BYTES_PER_USER` | 1 073 741 824 (1 GiB) |
| `ACCESS_TOKEN_TTL_SECONDS` | 3600 |
| `REFRESH_TOKEN_TTL_SECONDS` | 2 592 000 (30 days) |
| `WS_MAX_CONNECTIONS_PER_USER` | 8 |
| `WS_MAX_CONNECTIONS_TOTAL` | 10 000 |
| `WS_CHANNEL_CAPACITY` | 256 |
| `WS_IDLE_TIMEOUT_SECONDS` | 120 |
| `HTTP_TIMEOUT_SECONDS` | 30 |
| `SEALED_SENDER_ENABLED` | true |
| `SEALED_SENDER_CERT_TTL_SECONDS` | 86 400 (1 day) |
| `SEALED_SERVER_CERT_TTL_SECONDS` | 31 536 000 (365 days) |
| `RATE_LIMIT_SEALED_PER_MIN` | 120 |
| `SEALED_MESSAGE_RETENTION_SECONDS` | 604 800 (7 days; 0 disables) |
| `DELETED_MESSAGE_RETENTION_SECONDS` | 2 592 000 (30 days; 0 disables) |

Rate limits: per-IP global (`RATE_LIMIT_IP_PER_MIN`), per-IP auth
(`RATE_LIMIT_AUTH_PER_5MIN`), per-user writes (`RATE_LIMIT_WRITE_PER_MIN`),
per-user uploads (`RATE_LIMIT_UPLOAD_PER_HOUR`), E2EE lookups
(`RATE_LIMIT_E2EE_PER_MIN`), WebSocket frames
(`RATE_LIMIT_WS_FRAMES_PER_MIN`), prekey bundles per requester/target
(`RATE_LIMIT_BUNDLE_PER_HOUR`), chat creation
(`RATE_LIMIT_CHAT_CREATE_PER_HOUR`), avatar and chat-photo uploads
(`RATE_LIMIT_AVATAR_PER_HOUR`, with independent per-user buckets), and anonymous
sealed sends per client IP
(`RATE_LIMIT_SEALED_PER_MIN`). WebSocket tickets live
`WS_TICKET_TTL_SECONDS` seconds.

The server purges delivered/expired sealed messages and the envelope copies of
long-deleted messages once an hour (and on `messenger gc`); set the retention
variables to `0` to disable either category.

`SECRET_KEY` must be at least 32 bytes; the server refuses to start otherwise.
It also seeds the sealed-sender Ed25519 root/signer keys, so treat rotating it
as rotating the certificate chain.
