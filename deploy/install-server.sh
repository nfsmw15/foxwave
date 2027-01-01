#!/usr/bin/env bash
# Installs or updates the Foxwave server as a sandboxed systemd service.
#
#   sudo deploy/install-server.sh path/to/foxwave-server [--import-data DIR]
#
# Build the binary first (as your normal user):
#   cargo build --release -p foxwave-server
#
# --import-data copies an existing data directory (certificate, channels,
# admins) into the service's state directory, so clients keep trusting the
# server and admins keep their rights.
set -euo pipefail

if [[ $EUID -ne 0 ]]; then
  echo "Bitte mit sudo ausführen." >&2
  exit 1
fi

BIN=${1:?Pfad zur foxwave-server-Binary angeben}
IMPORT=""
if [[ ${2:-} == "--import-data" ]]; then
  IMPORT=${3:?Verzeichnis für --import-data angeben}
fi
HERE=$(cd "$(dirname "$0")" && pwd)

# --- Taking over an installation from before the renaming ("VoiceChat") ------
OLD_UNIT=/etc/systemd/system/voicechat-server.service
OLD_DATA=/var/lib/private/voicechat
NEW_DATA=/var/lib/private/foxwave
if [[ -f $OLD_UNIT ]]; then
  echo "Übernehme die bisherige Installation (voicechat-server) …"
  if [[ -e $NEW_DATA && -e $OLD_DATA ]]; then
    echo "Es gibt schon Daten in $NEW_DATA und alte in $OLD_DATA. Bitte von Hand klären." >&2
    exit 1
  fi
  systemctl disable --now voicechat-server
  if [[ -d /etc/voicechat && ! -e /etc/foxwave ]]; then
    # The old folder stays as a backup.
    cp -a /etc/voicechat /etc/foxwave
    for f in /etc/foxwave/server.toml /etc/foxwave/server.env; do
      [[ -f $f ]] && sed -i 's#/var/lib/voicechat#/var/lib/foxwave#g; s#/var/lib/private/voicechat#/var/lib/private/foxwave#g' "$f"
    done
  fi
  if [[ -d $OLD_DATA ]]; then
    mv "$OLD_DATA" "$NEW_DATA"
    [[ -L /var/lib/voicechat ]] && rm /var/lib/voicechat
  fi
  # Own additions, e.g. ReadWritePaths= for another files folder.
  if [[ -d $OLD_UNIT.d && ! -e /etc/systemd/system/foxwave-server.service.d ]]; then
    cp -a "$OLD_UNIT.d" /etc/systemd/system/foxwave-server.service.d
  fi
  rm -f "$OLD_UNIT" /usr/local/bin/voicechat-server
  echo "Daten liegen jetzt in $NEW_DATA, die Konfiguration in /etc/foxwave."
fi

install -m 0755 "$BIN" /usr/local/bin/foxwave-server
install -m 0644 "$HERE/foxwave-server.service" /etc/systemd/system/foxwave-server.service

install -d -m 0700 /etc/foxwave
install -m 0600 "$HERE/server.toml.example" /etc/foxwave/server.toml.example
if [[ ! -f /etc/foxwave/server.toml ]]; then
  install -m 0600 "$HERE/server.toml.example" /etc/foxwave/server.toml
  echo "Konfiguration angelegt: /etc/foxwave/server.toml"
fi
if [[ -f /etc/foxwave/server.env ]]; then
  echo "Hinweis: /etc/foxwave/server.env gilt weiter und hat Vorrang vor server.toml."
  echo "         Wer nur noch server.toml nutzen will, überträgt die Werte und löscht server.env."
fi

systemctl daemon-reload

if [[ -n $IMPORT ]]; then
  systemctl stop foxwave-server 2>/dev/null || true
  # With DynamicUser the real directory is /var/lib/private/foxwave.
  install -d -m 0700 /var/lib/private
  install -d -m 0700 /var/lib/private/foxwave
  # Don't keep the importing user's ownership; systemd hands the directory
  # to the service's dynamic user on start.
  cp -r --preserve=mode,timestamps "$IMPORT"/. /var/lib/private/foxwave/
  rm -f /var/lib/private/foxwave/*.tmp
  echo "Daten importiert aus $IMPORT"
fi

systemctl enable foxwave-server >/dev/null
systemctl restart foxwave-server

if command -v ufw >/dev/null && ufw status | grep -q "Status: active"; then
  port=$(grep -soP '^FOXWAVE_BIND=.*:\K[0-9]+' /etc/foxwave/server.env ||
    grep -soP '^\s*port\s*=\s*\K[0-9]+' /etc/foxwave/server.toml || echo 7744)
  ufw allow "$port/udp" comment "Foxwave" >/dev/null
  echo "Firewall: Port $port/udp freigegeben"
fi

sleep 1
systemctl --no-pager --lines=8 status foxwave-server || true
echo
echo "Sandbox-Bewertung (niedriger ist besser):"
systemd-analyze security foxwave-server 2>/dev/null | tail -1 || true
