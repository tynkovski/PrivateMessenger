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
| GET | `/v1/users/me/avatars` | gallery, newest first |
| POST | `/v1/users/me/avatars` | multipart `file`; PNG/JPEG → 512×512 JPEG; ≤ 5 MiB; max 20 |
| PUT | `/v1/users/me/avatar` | `{"file_id": 12}` or `{"file_id": null}` to clear |
| DELETE | `/v1/users/me/avatars/{id}` | removes an avatar from the gallery |
| GET | `/v1/users/{id}/avatar` | current avatar bytes (privacy-gated) |

## Chats

Chat kinds: `direct` and `group`. **Direct chats are not unique per pair** —
every `POST /v1/chats` creates a new chat, as planned in RUST-PLAN.md §7.

Roles: `owner`, `admin`, `moderator`, `member`.

| Action | Allowed roles |
|---|---|
| edit title/avatar | owner, admin |
| delete group | owner |
| add members | owner, admin, moderator |
| remove members | owner, admin (admins cannot remove admins) |
| pin messages | owner, admin, moderator |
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

Groups are capped at `MAX_GROUP_MEMBERS` (default 500) and blocked users
cannot be added to a group. Returns `201` with a `ChatDetailDto`:

```json
{
  "id": 7, "kind": "direct", "title": "", "avatar_id": null,
  "owner_id": 1, "created_at": 1730000000000, "updated_at": 1730000000000,
  "role": "owner", "member_count": 2, "last_message": null,
  "members": [{"user_id":1,"username":"alice","display_name":"Alice",
               "avatar_id":null,"role":"owner","joined_at":1730000000000,
               "online":true}]
}
```

### GET /v1/chats?limit=50&before_ts=&before_id=

Cursor pagination on `(updated_at, id)` descending. Returns `ChatDto[]` with
`last_message` when present.

### GET /v1/chats/{id}

`ChatDetailDto` for members. Non-members get `404`.

### PATCH /v1/chats/{id}

```json
{"title":"New title", "avatar_id":12}
```

`{"clear_avatar": true}` clears the chat avatar. Group title must be non-empty.

### DELETE /v1/chats/{id}

Direct chats: any member may delete. Groups: owner only. Deletes the chat for
everyone and emits `chat.deleted`.

### Members

| Method | Path | Body | Description |
|---|---|---|---|
| GET | `/v1/chats/{id}/members` | | `MemberDto[]` |
| POST | `/v1/chats/{id}/members` | `{"user_id":3}` | add to a group |
| DELETE | `/v1/chats/{id}/members/{user_id}` | | remove from a group |
| PUT | `/v1/chats/{id}/members/{user_id}/role` | `{"role":"moderator"}` | owner only; `owner` is rejected (use transfer) |
| POST | `/v1/chats/{id}/leave` | | direct chat → deleted; group owner must transfer first (`409`) |
| POST | `/v1/chats/{id}/transfer` | `{"user_id":3}` | owner → admin, target → owner |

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
   "reply_to":41,"attachment_ids":[9]}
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
- `(chat_id, client_id)` is unique: retries return the existing message and do
  not broadcast twice. Repeating the POST with the same `client_id` **appends**
  envelopes to the same message, so a large group can be delivered in chunks
  (up to 1000 envelopes per request); only newly added devices are pushed.
- `reply_to` must point to a live message in the same chat that you can see
  (not older than your group join time).
- Attachments must be your own uploads; a file can be bound to one chat only.

Response: `{"messages":[MessageDto...],"has_more":false}`.

### GET /v1/chats/{id}/messages

Query: `limit` (default 50, max 100) and **either** `before=<id>` (older page)
**or** `after=<id>` (newer page). Results are ascending by id. In group chats,
results start at your join time; history from before you joined is not returned.
Deleted messages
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

### POST /v1/messages/{id}/ack

Marks a message delivered for the **current device**; consumed by the E2EE
pending queue.

Message-scoped actions (`edit`, `delete`, `pin`/`unpin`, `ack`, `reply_to` and
reactions) treat messages from before your group join time as missing (`404`),
just like the message list does.

## Reactions

| Method | Path | Description |
|---|---|---|
| GET | `/v1/messages/{id}/reactions` | `{message_id, reactions:[{emoji, users:[ids]}]}` |
| PUT | `/v1/messages/{id}/reactions/{emoji}` | add your reaction |
| DELETE | `/v1/messages/{id}/reactions/{emoji}` | remove it |

`{emoji}` is percent-encoded. Only the 16 emoji from the capability document
are accepted; `❤️` (U+2764 U+FE0F) is normalised to `❤`, everything else is
`400`. Reactions on messages from before your group join time return `404`.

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
no longer have a referrer (orphaned attachments/avatars).

Response `200`: `{"id":9,"kind":"attachment","content_type":"...","size":123,"original_name":"x.bin","url":"/v1/files/9"}`.

### GET /v1/files/{id}

Owner, or a member of the file's chat. Avatars are visible according to the
owner's `privacy.avatar`. Otherwise `404`.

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
  "one_time_prekeys": [{"id": 1, "public_key": "base64 (32 bytes)"}]
}
```

Keys are bound to the device of the current session. Up to 1000 one-time
prekeys per request; ids must be non-negative.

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
  "signed_prekey":"...","signed_prekey_signature":"..."}]
```

### GET /v1/e2ee/bundle/{user_id}?device_id=phone

Returns the bundle and **consumes** one one-time prekey (it is deleted). When
the pool is empty, `one_time_prekey` is `null`.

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

Client-side, ratchet sessions are keyed by `chat_id + peer_device`, so deleting
one chat does not break the others.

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
are admins from registration.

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

Server frames:

| Type | Payload |
|---|---|
| `message.new` | `message` (single) or `messages` (bulk) |
| `message.edited` | `message` |
| `message.deleted` | `chat_id`, `message_id` |
| `message.pinned` | `chat_id`, `message_id`, `pinned` |
| `reaction.updated` | `chat_id`, `message_id`, `reactions` |
| `chat.new` | `chat` |
| `chat.updated` | `chat_id`, `title`, `avatar_id` |
| `chat.deleted` | `chat_id` |
| `chat.member_added` | `chat_id`, `member` |
| `chat.member_removed` | `chat_id`, `user_id` |
| `chat.role_changed` | `chat_id`, `user_id`, `role` |
| `chat.ownership_transferred` | `chat_id`, `owner_id` |
| `sealed.new` | `message` (opaque sealed envelope, no sender) |
| `typing` | `chat_id`, `user_id` |
| `subscribed` | `chat_ids` |
| `pong` | `t` |
| `error` | `code`, `message` |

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
(`RATE_LIMIT_CHAT_CREATE_PER_HOUR`), avatar uploads
(`RATE_LIMIT_AVATAR_PER_HOUR`), and anonymous sealed sends per client IP
(`RATE_LIMIT_SEALED_PER_MIN`). WebSocket tickets live
`WS_TICKET_TTL_SECONDS` seconds.

The server purges delivered/expired sealed messages and the envelope copies of
long-deleted messages once an hour (and on `messenger gc`); set the retention
variables to `0` to disable either category.

`SECRET_KEY` must be at least 32 bytes; the server refuses to start otherwise.
It also seeds the sealed-sender Ed25519 root/signer keys, so treat rotating it
as rotating the certificate chain.
