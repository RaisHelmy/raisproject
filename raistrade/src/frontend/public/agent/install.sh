#!/usr/bin/env bash
# RaisTrade moomoo OpenD agent — installer for Rocky Linux / RHEL / Alma (x86_64).
#   Install:    curl -fsSL https://raistrade.raishelmy.uk/agent/install.sh | sudo bash
#   + connect:  curl -fsSL https://raistrade.raishelmy.uk/agent/install.sh | sudo bash -s -- --token rta_… --name my-host
#   Update:     curl -fsSL https://raistrade.raishelmy.uk/agent/install.sh | sudo bash -s -- --update
#   Uninstall:  curl -fsSL https://raistrade.raishelmy.uk/agent/install.sh | sudo bash -s -- --uninstall
set -euo pipefail
SERVER="${RAISTRADE_SERVER:-https://raistrade.raishelmy.uk}"
BIN=/usr/local/bin/raistrade-agent OPT=/opt/raistrade-agent
MODE=install TOKEN="" NAME="" OPEND=""
while [ $# -gt 0 ]; do case "$1" in
  --update) MODE=update ;; --uninstall) MODE=uninstall ;;
  --token) TOKEN="$2"; shift ;; --name) NAME="$2"; shift ;; --opend) OPEND="$2"; shift ;; --server) SERVER="$2"; shift ;;
  *) echo "unknown option $1"; exit 1 ;; esac; shift; done

say() { printf '\033[1;33m▸\033[0m %s\n' "$*"; }
[ "$(id -u)" = 0 ] || { echo "Please run with sudo."; exit 1; }

if [ "$MODE" = uninstall ]; then
  if [ -x "$BIN" ]; then "$BIN" uninstall; else systemctl disable --now raistrade-agent 2>/dev/null || true; rm -rf /etc/raistrade-agent "$OPT" /etc/systemd/system/raistrade-agent.service; systemctl daemon-reload; fi
  exit 0
fi

[ "$(uname -m)" = x86_64 ] || { echo "Only x86_64 is supported for now."; exit 1; }
command -v dnf >/dev/null || { echo "This installer is for Rocky Linux / RHEL (dnf)."; exit 1; }

# The agent talks to OpenD natively (Rust); no Python or moomoo SDK is needed any more.
# Older installs: remove the unused SDK venv.
rm -rf "$OPT/venv"

say "Creating service user 'raistrade' (no shell, no home)"
id -u raistrade >/dev/null 2>&1 || useradd --system --no-create-home --shell /sbin/nologin raistrade
mkdir -p /etc/raistrade-agent /var/lib/raistrade-agent
chown root:raistrade /etc/raistrade-agent && chmod 750 /etc/raistrade-agent
chown raistrade:raistrade /var/lib/raistrade-agent && chmod 700 /var/lib/raistrade-agent

say "Downloading raistrade-agent"
TMP=$(mktemp)
curl -fsSL "$SERVER/agent/raistrade-agent-x86_64" -o "$TMP"
WANT=$(curl -fsSL "$SERVER/agent/version.json" | grep -o '"sha256":"[0-9a-f]*"' | cut -d'"' -f4)
HAVE=$(sha256sum "$TMP" | cut -d' ' -f1)
[ "$WANT" = "$HAVE" ] || { echo "Checksum mismatch — aborting."; rm -f "$TMP"; exit 1; }
# Release signature (ed25519, key pinned here and in the agent).
command -v openssl >/dev/null || dnf install -y -q openssl >/dev/null
PUB=$(mktemp); SIG=$(mktemp)
printf -- '-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAeeUlUC5gJhjdCcgD77VU/treDYPJMsBrKiX74Rd1wfc=\n-----END PUBLIC KEY-----\n' > "$PUB"
curl -fsSL "$SERVER/agent/raistrade-agent-x86_64.sig" -o "$SIG"
openssl pkeyutl -verify -pubin -inkey "$PUB" -rawin -in "$TMP" -sigfile "$SIG" >/dev/null || { echo "Release signature check failed — aborting."; rm -f "$TMP" "$PUB" "$SIG"; exit 1; }
rm -f "$PUB" "$SIG"
install -m 755 "$TMP" "$BIN"; rm -f "$TMP"
# sudo on Rocky/RHEL only searches /usr/bin etc. (secure_path), so make `sudo raistrade-agent …` work.
ln -sf "$BIN" /usr/bin/raistrade-agent
say "$("$BIN" version) installed"

if [ "$MODE" = update ]; then
  [ -f /etc/raistrade-agent/config.json ] && systemctl restart raistrade-agent && say "Agent restarted with the new version."
  exit 0
fi

if [ -n "$TOKEN" ]; then
  ARGS=(connect --server "$SERVER" --token "$TOKEN")
  [ -n "$NAME" ] && ARGS+=(--name "$NAME"); [ -n "$OPEND" ] && ARGS+=(--opend "$OPEND")
  "$BIN" "${ARGS[@]}"
else
  say "Next: sudo raistrade-agent connect --token <TOKEN> --name <NAME>   (copy from RaisTrade ⚙ Settings)"
fi
