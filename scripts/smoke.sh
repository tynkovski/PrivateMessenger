#!/usr/bin/env bash
# End-to-end smoke test against the real binary.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="$ROOT/target/debug/messenger"
WORK=/tmp/messenger-smoke
PORT=30399
BASE="http://127.0.0.1:$PORT"

rm -rf "$WORK"
mkdir -p "$WORK/uploads"

export SECRET_KEY=smoke-secret-key-change-me-0123456789
export DATABASE_URL="sqlite://$WORK/db.sqlite"
export UPLOAD_DIR="$WORK/uploads"
export CERT_DIR="$WORK/certs"
export HOST=127.0.0.1
export PORT
export RUST_LOG=warn

"$BIN" serve >"$WORK/server.log" 2>&1 &
SERVER=$!
cleanup() {
  kill "$SERVER" 2>/dev/null || true
  wait "$SERVER" 2>/dev/null || true
}
trap cleanup EXIT

for _ in $(seq 1 60); do
  if curl -fsS "$BASE/health" >/dev/null 2>&1; then
    break
  fi
  sleep 0.25
done

echo "== health"
curl -fsS "$BASE/health" | jq -e '.status == "ok" and .database == "sqlite"' >/dev/null

echo "== capabilities"
curl -fsS "$BASE/.well-known/messenger" | jq -e '.limits.upload_bytes == 50331648' >/dev/null

echo "== local file permissions"
test "$(stat -c '%a' "$WORK/db.sqlite")" = "600"
test "$(stat -c '%a' "$UPLOAD_DIR")" = "700"

echo "== register"
ALICE=$(curl -fsS -X POST "$BASE/v1/auth/register" -H 'content-type: application/json' \
  -d '{"username":"alice","password":"correct horse battery","device_id":"alice-1","device_name":"Alice phone"}')
ALICE_TOKEN=$(echo "$ALICE" | jq -r .access_token)
ALICE_ID=$(echo "$ALICE" | jq -r .user.id)
ALICE_REFRESH=$(echo "$ALICE" | jq -r .refresh_token)

BOB=$(curl -fsS -X POST "$BASE/v1/auth/register" -H 'content-type: application/json' \
  -d '{"username":"bob","password":"correct horse battery","device_id":"bob-1"}')
BOB_TOKEN=$(echo "$BOB" | jq -r .access_token)
BOB_ID=$(echo "$BOB" | jq -r .user.id)

MALLORY=$(curl -fsS -X POST "$BASE/v1/auth/register" -H 'content-type: application/json' \
  -d '{"username":"mallory","password":"correct horse battery","device_id":"mallory-1"}')
MALLORY_TOKEN=$(echo "$MALLORY" | jq -r .access_token)

echo "== wrong password is rejected"
CODE=$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/v1/auth/login" -H 'content-type: application/json' \
  -d '{"username":"alice","password":"nope"}')
test "$CODE" = "401"

echo "== profile + privacy"
curl -fsS -X PATCH "$BASE/v1/users/me" -H "authorization: Bearer $ALICE_TOKEN" -H 'content-type: application/json' \
  -d '{"display_name":"Alice","bio":"hi"}' | jq -e '.display_name == "Alice"' >/dev/null
curl -fsS -X PUT "$BASE/v1/users/me/privacy" -H "authorization: Bearer $ALICE_TOKEN" -H 'content-type: application/json' \
  -d '{"presence":false}' | jq -e '.privacy.presence == false' >/dev/null

echo "== direct chats are not unique per pair"
CHAT1=$(curl -fsS -X POST "$BASE/v1/chats" -H "authorization: Bearer $ALICE_TOKEN" -H 'content-type: application/json' \
  -d "{\"kind\":\"direct\",\"member_ids\":[$BOB_ID]}")
CHAT2=$(curl -fsS -X POST "$BASE/v1/chats" -H "authorization: Bearer $ALICE_TOKEN" -H 'content-type: application/json' \
  -d "{\"kind\":\"direct\",\"member_ids\":[$BOB_ID]}")
CHAT_ID=$(echo "$CHAT1" | jq -r .id)
CHAT2_ID=$(echo "$CHAT2" | jq -r .id)
test "$CHAT_ID" != "$CHAT2_ID"

echo "== outsider is rejected"
CODE=$(curl -s -o /dev/null -w '%{http_code}' "$BASE/v1/chats/$CHAT_ID/messages" -H "authorization: Bearer $MALLORY_TOKEN")
test "$CODE" = "404"

echo "== bulk send + list"
SENT=$(curl -fsS -X POST "$BASE/v1/chats/$CHAT_ID/messages" -H "authorization: Bearer $ALICE_TOKEN" -H 'content-type: application/json' \
  -d '{"messages":[{"client_id":"s1","ciphertext":"aGVsbG8="},{"client_id":"s2","ciphertext":"d29ybGQ="}]}')
MSG_ID=$(echo "$SENT" | jq -r '.messages[0].id')
echo "$SENT" | jq -e '.messages | length == 2' >/dev/null
curl -fsS "$BASE/v1/chats/$CHAT_ID/messages" -H "authorization: Bearer $BOB_TOKEN" | jq -e '.messages | length == 2' >/dev/null

echo "== reactions and pins"
curl -fsS -X PUT "$BASE/v1/messages/$MSG_ID/reactions/%E2%9D%A4%EF%B8%8F" -H "authorization: Bearer $BOB_TOKEN" \
  | jq -e '.reactions[0].emoji == "❤"' >/dev/null
CODE=$(curl -s -o /dev/null -w '%{http_code}' -X PUT "$BASE/v1/messages/$MSG_ID/reactions/%F0%9F%8D%95" -H "authorization: Bearer $BOB_TOKEN")
test "$CODE" = "400"
CODE=$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/v1/messages/$MSG_ID/pin" -H "authorization: Bearer $ALICE_TOKEN")
test "$CODE" = "204"
curl -fsS "$BASE/v1/chats/$CHAT_ID/pins" -H "authorization: Bearer $BOB_TOKEN" | jq -e '.messages | length == 1' >/dev/null

echo "== file upload/download"
head -c 1048576 /dev/urandom >"$WORK/file.bin"
UPLOADED=$(curl -fsS -X POST "$BASE/v1/files" -H "authorization: Bearer $ALICE_TOKEN" \
  -F "chat_id=$CHAT_ID" -F "file=@$WORK/file.bin;type=application/octet-stream")
FILE_ID=$(echo "$UPLOADED" | jq -r .id)
curl -fsS -o "$WORK/downloaded.bin" "$BASE/v1/files/$FILE_ID" -H "authorization: Bearer $BOB_TOKEN"
cmp "$WORK/file.bin" "$WORK/downloaded.bin"
CODE=$(curl -s -o /dev/null -w '%{http_code}' "$BASE/v1/files/$FILE_ID" -H "authorization: Bearer $MALLORY_TOKEN")
test "$CODE" = "404"

echo "== avatar upload (PNG -> 512x512 JPEG)"
python3 - "$WORK/avatar.png" <<'PY'
import base64, sys
data = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=="
)
open(sys.argv[1], "wb").write(data)
PY
AVATAR=$(curl -fsS -X POST "$BASE/v1/users/me/avatars" -H "authorization: Bearer $ALICE_TOKEN" \
  -F "file=@$WORK/avatar.png;type=image/png")
echo "$AVATAR" | jq -e '.content_type == "image/jpeg"' >/dev/null
curl -fsS -o "$WORK/avatar.jpg" "$BASE/v1/users/$ALICE_ID/avatar" -H "authorization: Bearer $BOB_TOKEN"
python3 - "$WORK/avatar.jpg" <<'PY'
import sys
data = open(sys.argv[1], "rb").read()
assert data[:2] == b"\xff\xd8", data[:8]
assert len(data) > 1000, len(data)
PY

echo "== e2ee prekeys + bundle"
KEY32=$(python3 -c 'import base64;print(base64.b64encode(bytes([1])*32).decode())')
KEY33=$(python3 -c 'import base64;print(base64.b64encode(bytes([3])*33).decode())')
SIG=$(python3 -c 'import base64;print(base64.b64encode(bytes([2])*64).decode())')
OTK=$(python3 -c 'import base64;print(base64.b64encode(bytes([4])*32).decode())')
CODE=$(curl -s -o /dev/null -w '%{http_code}' -X PUT "$BASE/v1/e2ee/keys" -H "authorization: Bearer $ALICE_TOKEN" -H 'content-type: application/json' \
  -d "{\"identity_key\":\"$KEY33\",\"registration_id\":42,\"signed_prekey_id\":7,\"signed_prekey\":\"$KEY32\",\"signed_prekey_signature\":\"$SIG\",\"one_time_prekeys\":[{\"id\":1,\"public_key\":\"$OTK\"}]}")
test "$CODE" = "204"
curl -fsS "$BASE/v1/e2ee/bundle/$ALICE_ID?device_id=alice-1" -H "authorization: Bearer $BOB_TOKEN" | jq -e '.one_time_prekey != null' >/dev/null
curl -fsS "$BASE/v1/e2ee/bundle/$ALICE_ID?device_id=alice-1" -H "authorization: Bearer $BOB_TOKEN" | jq -e '.one_time_prekey == null' >/dev/null

echo "== turn disabled"
CODE=$(curl -s -o /dev/null -w '%{http_code}' "$BASE/v1/calls/turn-credentials" -H "authorization: Bearer $ALICE_TOKEN")
test "$CODE" = "503"

echo "== websocket ticket"
TICKET=$(curl -fsS -X POST "$BASE/v1/ws/ticket" -H "authorization: Bearer $ALICE_TOKEN" | jq -r .ticket)
test -n "$TICKET"
CODE=$(curl -s -o /dev/null -w '%{http_code}' --max-time 3 \
  -H "Connection: Upgrade" -H "Upgrade: websocket" -H "Sec-WebSocket-Version: 13" \
  -H "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==" \
  "$BASE/v1/ws?ticket=$TICKET" || true)
test "$CODE" = "101"
# tickets are single-use
CODE=$(curl -s -o /dev/null -w '%{http_code}' --max-time 3 \
  -H "Connection: Upgrade" -H "Upgrade: websocket" -H "Sec-WebSocket-Version: 13" \
  -H "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==" \
  "$BASE/v1/ws?ticket=$TICKET" || true)
test "$CODE" = "401"
# access tokens in the URL are rejected
CODE=$(curl -s -o /dev/null -w '%{http_code}' --max-time 3 \
  -H "Connection: Upgrade" -H "Upgrade: websocket" -H "Sec-WebSocket-Version: 13" \
  -H "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==" \
  "$BASE/v1/ws?token=$ALICE_TOKEN" || true)
test "$CODE" = "400"

echo "== refresh + logout revokes the session"
REFRESHED=$(curl -fsS -X POST "$BASE/v1/auth/refresh" -H 'content-type: application/json' \
  -d "{\"refresh_token\":\"$ALICE_REFRESH\"}")
NEW_TOKEN=$(echo "$REFRESHED" | jq -r .access_token)
CODE=$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/v1/auth/logout" -H "authorization: Bearer $NEW_TOKEN")
test "$CODE" = "204"
CODE=$(curl -s -o /dev/null -w '%{http_code}' "$BASE/v1/users/me" -H "authorization: Bearer $NEW_TOKEN")
test "$CODE" = "401"

cleanup
trap - EXIT

echo "== TLS"
export PORT=30398
BASE_TLS="https://127.0.0.1:$PORT"
export DATABASE_URL="sqlite://$WORK/db-tls.sqlite"
export TLS=true
"$BIN" serve >"$WORK/server-tls.log" 2>&1 &
SERVER=$!
trap cleanup EXIT
for _ in $(seq 1 60); do
  if curl -kfsS "$BASE_TLS/health" >/dev/null 2>&1; then
    break
  fi
  sleep 0.25
done
curl -kfsS "$BASE_TLS/health" | jq -e '.status == "ok"' >/dev/null
test -s "$CERT_DIR/cert.pem"
test -s "$CERT_DIR/key.pem"
test "$(stat -c '%a' "$CERT_DIR/key.pem")" = "600"
test "$(stat -c '%a' "$CERT_DIR/cert.pem")" = "644"

echo "SMOKE OK"
