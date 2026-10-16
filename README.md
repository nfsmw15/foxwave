# VoiceChat

Sprachchat nach dem Vorbild von TeamSpeak: eigener Server, Kanäle, Gruppen mit Rechten, Textchat und Sprache mit niedriger Latenz.

## Aufbau

| Pfad | Inhalt |
| --- | --- |
| `crates/protocol` | Gemeinsames Protokoll (Nachrichten, Rechte, Sprachpaket-Format) |
| `crates/server` | Server (`voicechat-server`) |
| `crates/client-core` | Netzwerkkern des Clients: Identität, Verbindung, Anmeldung |
| `crates/audio` | Audio: Aufnahme, Rauschunterdrückung, Sprachaktivierung, Opus, Jitter-Puffer, Mischer |
| `apps/client` | Desktop-/Android-Client (Tauri 2 + React) |

**Transport:** QUIC (UDP, verschlüsselt). Steuernachrichten laufen über einen zuverlässigen Stream, Sprache als Opus-Frames (20 ms) in QUIC-Datagrammen. Der Server dekodiert kein Audio, er leitet die Pakete nur an die Leute im selben Kanal weiter.

**Identität:** Jeder Client erzeugt beim ersten Start einen ed25519-Schlüssel. Der öffentliche Schlüssel ist die Nutzer-ID, an die der Server die Gruppe bindet. Der Client merkt sich den Zertifikats-Fingerabdruck jedes Servers und warnt, wenn er sich ändert.

## Voraussetzungen (Linux)

```sh
sudo apt install libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libopus-dev libasound2-dev
```

Dazu Rust (rustup) und Node.js ≥ 20.

## Server

```sh
cargo run -p voicechat-server -- --bind 0.0.0.0:9987 --name "Mein Server"
```

- Daten (Zertifikat, Kanäle, Nutzer) liegen in `./data` (änderbar mit `--data-dir`).
- Beim ersten Start gibt der Server einen **Berechtigungsschlüssel** aus. Im Client unter „Schlüssel einlösen“ eingeben, um Admin zu werden.
- Port 9987/UDP muss erreichbar sein.

Gruppen: **Admin** (alles), **Moderator** (Kanäle verwalten, verschieben, kicken), **Normal** (sprechen, schreiben). Man kann nur auf Nutzer einwirken, die keine Rechte haben, die man selbst nicht hat.

## Client

```sh
cd apps/client
npm install
npm run tauri dev      # Entwicklung
npm run tauri build    # Installationspaket
```

Einstellungen, Identität und vertraute Server liegen im App-Konfigurationsordner (Linux: `~/.config/de.nfsmw15.voicechat/`).

## Tests

```sh
cargo test --workspace
```

Die End-to-End-Tests in `crates/server/tests` starten einen echten Server und verbinden echte Clients.
