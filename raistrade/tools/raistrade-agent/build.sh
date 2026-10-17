#!/usr/bin/env bash
# Builds the static agent binary and publishes it (with version.json) into the RaisTrade static assets.
set -euo pipefail
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:$PATH"
CC_x86_64_unknown_linux_musl=gcc cargo build --release --target x86_64-unknown-linux-musl
OUT=../../src/frontend/public/agent
B=target/x86_64-unknown-linux-musl/release/raistrade-agent
cp "$B" "$OUT/raistrade-agent-x86_64"
V=$("$B" version | awk '{print $2}')
# Sign the release with the build host's key (public half is pinned in the agent and install.sh).
KEY=${RELEASE_KEY:-$HOME/.config/raistrade/release_ed25519.pem}
openssl pkeyutl -sign -inkey "$KEY" -rawin -in "$B" -out "$OUT/raistrade-agent-x86_64.sig"
SIG=$(base64 -w0 "$OUT/raistrade-agent-x86_64.sig")
printf '{"version":"%s","sha256":"%s","sig":"%s","size":%s,"arch":"x86_64","built":"%s"}\n' "$V" "$(sha256sum "$B" | cut -d' ' -f1)" "$SIG" "$(stat -c%s "$B")" "$(date -u +%FT%TZ)" > "$OUT/version.json"
cat "$OUT/version.json"
