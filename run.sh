#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")"

if ! command -v cargo >/dev/null 2>&1; then
    echo "error: cargo not found; install Rust 1.88+ first" >&2
    exit 1
fi

# First local run: create a development .env with a stable SECRET_KEY.
# An existing .env is never touched.
if [ ! -f .env ]; then
    if command -v openssl >/dev/null 2>&1; then
        secret="$(openssl rand -base64 48)"
    else
        secret="$(head -c 48 /dev/urandom | base64)"
    fi
    umask 077
    cat > .env <<EOF
SECRET_KEY=$secret
DATABASE_URL=sqlite://data/messenger.db
UPLOAD_DIR=data/uploads
CERT_DIR=data/certs
PUSH_PROVIDER=none
EOF
    echo "created .env (local development, push disabled)"
else
    # .env is loaded by the server itself; make the common failure explicit.
    if [ -z "${SECRET_KEY:-}" ] && ! grep -qE '^[[:space:]]*SECRET_KEY=[^[:space:]]' .env; then
        echo "error: SECRET_KEY is not set in .env and not in the environment" >&2
        echo "add SECRET_KEY=... to .env (for example: openssl rand -base64 48)" >&2
        exit 1
    fi
fi

# `./run.sh` serves; anything else is passed to the CLI:
#   ./run.sh migrate
#   ./run.sh gc
#   ./run.sh serve --port 30301
if [ "$#" -eq 0 ]; then
    set -- serve
fi

echo "starting messenger: cargo run -p messenger-server -- $*"
echo "push provider: ${PUSH_PROVIDER:-none unless set in .env}"
exec cargo run -p messenger-server -- "$@"
