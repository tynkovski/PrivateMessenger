# Возможности: каналы и guild-серверы

Подробное описание моделей, которые в README упомянуты кратко. API-эндпоинты
и форматы — в [api.md](api.md).

## Channels

Channels are Telegram-style broadcast chats built on the same membership, role
and E2EE envelope model as groups:

- **Roles:** `owner`/`admin` create posts; `moderator` moderates (deletes)
  comments and pins posts; `member` is a subscriber that reads, reacts and —
  when `comments_enabled` is on — comments.
- **Public channels** have a unique `@username`, are discoverable with
  `GET /v1/channels/{username}` and joinable with
  `POST /v1/channels/{username}/join`. Private channels omit the username and
  are joined by an admin adding subscribers.
- **Posts** are top-level messages; a post may reply to several other posts
  (`reply_to` is a list). **Comments** are messages with
  `comment_on = <post_id>` and may reply to several other comments in the same
  thread. Reactions work on both.
- The post feed (`GET /v1/chats/{id}/messages`) excludes comments and reports
  `comment_count`; comments are served by
  `/v1/chats/{id}/messages/{post_id}/comments`.
- Because the server is an opaque E2EE relay, subscribers see only content
  created after they joined (no ciphertext envelopes exist for older history).

## Guilds (Discord-style)

Guilds are servers that contain **named channels** of two kinds:

- **Text channels** — backed by a normal group chat (reusing messages,
  reactions, pins and E2EE); the channel exposes its `chat_id`. These backing
  chats are hidden from `GET /v1/chats` and managed only through the guild API.
- **Voice channels** — ephemeral in-memory rosters. `POST .../voice/join`
  returns the current participants plus TURN credentials (when configured) and
  broadcasts `voice.joined`; leaving broadcasts `voice.left`. Media is WebRTC and
  signalling uses the existing WS `call.*` relay, now allowed for shared-guild
  members as well as shared chats.

Guild roles reuse `owner`/`admin`/`moderator`/`member`; owner/admin manage
channels and members, only the owner changes roles, transfers ownership or
deletes the guild. Roles are mirrored onto every text channel's backing chat.

**Mutes** are per-member with a nullable `expires_at`: `null` means indefinite,
a timestamp means muted until then. The owner/admin/moderator hierarchy applies
(you can only mute lower-ranked members, and never yourself). Group and channel
mutes block sending messages/comments, editing, adding reactions and typing;
guild mutes are mirrored onto every backing text channel. Voice has a separate
ephemeral mute (self-mute, or server-mute by a moderator+). Expired mutes are
ignored at request time and `messenger gc` clears stale rows.

**Kicks and bans.** Admins/owners can kick a member (no ban) or ban them. A ban
lives in `guild_bans` with a nullable `expires_at` (`null` = indefinite) and
blocks re-entry via `POST /v1/guilds/{id}/members` until it is lifted or
expires; `DELETE .../bans/{user_id}` unbans. Admins cannot ban/kick admins and
the owner is protected. **Voice** also supports deafen (incoming audio) in
addition to mute: self or server-controlled by a moderator+, independent of
the text mute.
