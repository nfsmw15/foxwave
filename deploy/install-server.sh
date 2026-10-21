#!/usr/bin/env bash
# Installs or updates the VoiceChat server as a sandboxed systemd service.
#
#   sudo deploy/install-server.sh path/to/voicechat-server [--import-data DIR]
#
# Build the binary first (as your normal user):
#   cargo build --release -p voicechat-server
#
# --import-data copies an existing data directory (certificate, channels,
# admins) into the service's state directory, so clients keep trusting the
# server and admins keep their rights.
set -euo pipefail

if [[ $EUID -ne 0 ]]; then
  echo "Bitte mit sudo ausführen." >&2
  exit 1
fi

BIN=${1:?Pfad zur voicechat-server-Binary angeben}
IMPORT=""
if [[ ${2:-} == "--import-data" ]]; then
  IMPORT=${3:?Verzeichnis für --import-data angeben}
fi
HERE=$(cd "$(dirname "$0")" && pwd)

install -m 0755 "$BIN" /usr/local/bin/voicechat-server
install -m 0644 "$HERE/voicechat-server.service" /etc/systemd/system/voicechat-server.service

install -d -m 0700 /etc/voicechat
install -m 0600 "$HERE/server.toml.example" /etc/voicechat/server.toml.example
if [[ ! -f /etc/voicechat/server.toml ]]; then
  install -m 0600 "$HERE/server.toml.example" /etc/voicechat/server.toml
  echo "Konfiguration angelegt: /etc/voicechat/server.toml"
fi
if [[ -f /etc/voicechat/server.env ]]; then
  echo "Hinweis: /etc/voicechat/server.env gilt weiter und hat Vorrang vor server.toml."
  echo "         Wer nur noch server.toml nutzen will, überträgt die Werte und löscht server.env."
fi

systemctl daemon-reload

if [[ -n $IMPORT ]]; then
  systemctl stop voicechat-server 2>/dev/null || true
  # With DynamicUser the real directory is /var/lib/private/voicechat.
  install -d -m 0700 /var/lib/private
  install -d -m 0700 /var/lib/private/voicechat
  # Don't keep the importing user's ownership; systemd hands the directory
  # to the service's dynamic user on start.
  cp -r --preserve=mode,timestamps "$IMPORT"/. /var/lib/private/voicechat/
  rm -f /var/lib/private/voicechat/*.tmp
  echo "Daten importiert aus $IMPORT"
fi

systemctl enable voicechat-server >/dev/null
systemctl restart voicechat-server

if command -v ufw >/dev/null && ufw status | grep -q "Status: active"; then
  port=$(grep -soP '^VOICECHAT_BIND=.*:\K[0-9]+' /etc/voicechat/server.env ||
    grep -soP '^\s*port\s*=\s*\K[0-9]+' /etc/voicechat/server.toml || echo 7744)
  ufw allow "$port/udp" comment "VoiceChat" >/dev/null
  echo "Firewall: Port $port/udp freigegeben"
fi

sleep 1
systemctl --no-pager --lines=8 status voicechat-server || true
echo
echo "Sandbox-Bewertung (niedriger ist besser):"
systemd-analyze security voicechat-server 2>/dev/null | tail -1 || true
