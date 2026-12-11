# Security status

> Технический справочник. Кратко — в [README](../README.md).

This is a backend MVP, not an audited product.

- **The server does not implement E2EE; it is an opaque relay.** Actual
  encryption is performed by clients. The reference console client (a separate
  `messenger-client` repository) uses real `libsignal` (PQXDH + Double Ratchet);
  the server stores whatever opaque ciphertext it is given.
- TLS is **off by default**. Run behind a TLS reverse proxy or set `TLS=true`.
  The server warns when `HOST` is not loopback and TLS is disabled. Docker
  Compose binds to `127.0.0.1` by default.
- Passwords use Argon2id; refresh tokens are stored only as SHA-256 hashes.
- Access tokens are bound to a session and a device; revocation is checked on
  every request, and revoking/logging out/suspending closes live WebSockets.
- WebSocket handshakes use one-time tickets (`POST /v1/ws/ticket`), so access
  tokens do not appear in URLs or proxy logs. The `Authorization` header is
  still accepted for non-browser clients.
- Message bodies are opaque; the server validates size and envelope shape only.
- File access requires chat membership; personal avatars honour the owner's
  privacy flag, while group/channel photos are readable by their chat members.
  Uploads have a per-user rate limit and storage quota, and `messenger gc`
  removes files that are no longer referenced (gallery entries are kept until
  explicitly deleted or the account is removed).
- Prekeys are rate-limited per requester/target (default 30/hour) to bound
  one-time-prekey exhaustion, and one-time prekeys are popped atomically so two
  requests never receive the same key. Device key endpoints require a shared
  chat, and sender keys are bound to the requesting session's device.
- Refresh tokens are rotated atomically (compare-and-swap); replaying a
  rotated-away token, or racing two refreshes with the same token, revokes the
  whole session (reuse detection).
- The bootstrap admin is only created when the account is absent; an existing
  account is never silently promoted unless `BOOTSTRAP_FORCE_PROMOTE=true` is
  set explicitly. `ADMIN_USERNAMES` entries are **reserved** names, not
  auto-promotions: `/v1/auth/register` rejects them, and admin rights are granted
  only via the bootstrap account or `PUT /v1/admin/users/{id}/admin`. Deleting a
  user keeps their login reserved.
- New group members see only messages created after they joined; reactions,
  pins, replies, ack, edit and delete on older messages return `404`.
- Blocking prevents both direct chats and adding a user to a group, and hides
  avatars and avatar galleries in both directions.
- WebSocket connections are bounded (per user and globally), use a bounded
  send queue (slow clients are disconnected), and enforce an idle timeout and
  an inbound frame rate limit.
- On Unix, the SQLite database, uploads and TLS private key are created with
  restrictive permissions (0600/0700).
- Sealed sender (Signal-style anonymous delivery) is implemented server-side:
  opaque envelopes are queued per recipient device with no sender or chat
  metadata, authorised by a hashed unidentified access key, and validated by
  recipients through an Ed25519 sender-certificate chain. See
  [api.md](api.md#sealed-sender).
- Sealed delivery is bounded per recipient device
  (`MAX_SEALED_PENDING_PER_DEVICE`) and acknowledgements are rate-limited, so
  an anonymous sender cannot exhaust a recipient's storage.
- `/v1/auth/*` requests are body-capped and rate-limited per account as well as
  per IP, which also bounds distributed password guessing against one username.
- Multi-device delivery: every message carries a separate ciphertext per
  recipient device (`envelopes` in the message API). History, pending queue and
  acknowledgements are resolved per device, and WebSocket frames are delivered
  only to the addressed device. See [api.md](api.md#messages).

## Known limitations (not yet fixed)

- On the **authenticated chat API** the server sees routing metadata: sender,
  chat, timestamps, sizes, IP. The **sealed-sender** path hides sender and chat
  from the relay, but the destination, timing, sizes and IP are still visible.
- User IDs are sequential, so resources are enumerable by an authenticated user.
- Rate limits are in-memory and per-instance; sealed delivery is rate-limited by
  client IP (the sender identity is not available).
- Identity-key changes are not pinned; clients must verify safety numbers.
- Sealed delivery is not subscribed to server-side block lists or membership:
  recipients must validate the sender certificate and filter client-side.
- Push notifications go through the configured provider (Google FCM or a
  self-hosted ntfy), which learns delivery metadata (destination token/topic,
  timing). Payloads contain no message text; FCM fallback notifications and
  ntfy topic mode display a generic "New message" string chosen by the server.
- No third-party audit or fuzzing yet. CI runs `cargo test`, `cargo clippy`
  and `rustsec/audit-check` (`cargo-audit`); password change/2FA are still out
  of scope.

The reference client uses `libsignal`, but do not describe this deployment as
"Signal-level" until the full stack has been audited.
