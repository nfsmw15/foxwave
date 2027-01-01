# Entwicklung

## Aufbau

| Pfad | Inhalt |
| --- | --- |
| `shared/protocol` | Gemeinsames Protokoll (Nachrichten, Rechte, Sprachpaket-Format) |
| `server` | Server (`foxwave-server`) |
| `shared/client-core` | Netzwerkkern des Clients: Identität, Verbindung, Anmeldung |
| `shared/audio` | Aufnahme, Rauschunterdrückung, Sprachaktivierung, Opus, Jitter-Puffer, Mischer |
| `client` | Desktop-Client (Tauri 2 + React) |

**Transport:** QUIC (UDP, verschlüsselt). Steuernachrichten laufen über einen zuverlässigen Stream, Sprache als Opus-Frames (20 ms) in QUIC-Datagrammen. Der Server dekodiert kein Audio, er leitet die Pakete nur an die Leute im selben Kanal weiter.

**Identität:** Jeder Client erzeugt beim ersten Start einen ed25519-Schlüssel. Der öffentliche Schlüssel ist die Nutzer-ID, an die der Server die Gruppe bindet. Der Client merkt sich den Zertifikats-Fingerabdruck jedes Servers und warnt, wenn er sich ändert.

## Bauen

Gebraucht werden Rust (rustup) und Node.js ab Version 20. Unter Debian, Ubuntu und Linux Mint dazu:

```sh
sudo apt install build-essential cmake pkg-config libasound2-dev libssl-dev \
  libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev
```

Server zum Ausprobieren starten (Daten landen in `./data`):

```sh
cargo run -p foxwave-server -- --name "Mein Server"
```

Client:

```sh
cd client
npm install
npm run tauri dev      # Entwicklung
npm run tauri build    # Installationspaket
```

Einstellungen, Identität und vertraute Server liegen im App-Konfigurationsordner (Linux: `~/.config/de.nfsmw15.foxwave/`).

## Tests

```sh
cargo test --workspace
```

Die End-to-End-Tests in `server/tests` starten einen echten Server und verbinden echte Clients. Auf GitHub laufen die Tests bei jedem Push, dazu eine Prüfung der Abhängigkeiten auf bekannte Sicherheitslücken, auch wöchentlich.

## Veröffentlichen

1. Version in `Cargo.toml`, `client/package.json` und `client/src-tauri/tauri.conf.json` erhöhen und das [Änderungsprotokoll](../CHANGELOG.md) ergänzen.
2. Im Änderungsprotokoll „noch nicht veröffentlicht“ durch das Datum ersetzen. Der Abschnitt erscheint auch im Updater des Clients.
3. Tag `v<Version>` pushen. GitHub baut die Pakete für Linux und Windows, signiert sie und legt einen Release-Entwurf mit Prüfsummen und `latest.json` an.
4. Entwurf prüfen und veröffentlichen, **nicht** als „Pre-release“: Solche übergeht der Updater. Ab jetzt bieten alle Clients die neue Version an.

Der Updater liest `latest.json` aus dem neuesten Release. Signiert wird mit dem Schlüssel aus den Secrets `TAURI_SIGNING_PRIVATE_KEY` und `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`; der öffentliche Teil steht in `tauri.conf.json`. Ohne den privaten Schlüssel nimmt kein installierter Client mehr Updates an.

Ändert sich das Protokoll, `PROTOCOL_VERSION` in `shared/protocol` erhöhen: Client und Server müssen dieselbe Protokollversion haben.

**Vor 1.0 geplant:** Client und Server handeln beim Verbinden aus, was beide können, damit ältere Clients auf neuere Server kommen und umgekehrt. Bis dahin ist jede Protokolländerung ein harter Schnitt.

## Logo

Die Vorlagen liegen in [client/logo](../client/logo). `npm run tauri icon app-icon.png` erzeugt daraus die meisten Symbole. Zwei Dateien in `client/src-tauri/icons` sind von Hand gebaut und danach zu erneuern: `icon.ico` zeigt bei 16 und 24 Pixeln nur den Kopf, und `tray-head-128.rgba` ist der Kopf als rohe Bilddaten für das Symbol neben der Uhr.
