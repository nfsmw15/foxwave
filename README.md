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

Zum Ausprobieren:

```sh
cargo run -p voicechat-server -- --name "Mein Server"
```

- Lauscht auf UDP-Port **7744** (IPv4 und IPv6). Bewusst nicht 9987, den nutzt TeamSpeak.
- Daten (Zertifikat, Kanäle, Admins) liegen in `./data` (`--data-dir`).
- Beim ersten Start gibt der Server einen **Berechtigungsschlüssel** aus. Im Client unter „Schlüssel einlösen“ eingeben, um Admin zu werden.
- Name, Beschreibung, Passwort und Limits stellt ein Admin im Client unter **„Server bearbeiten“** ein; Änderungen wirken sofort. Die Kommandozeilen-Optionen bzw. Umgebungsvariablen (`--help`) sind nur die Startwerte beim allerersten Start.

### Virtuelle Server

Eine Instanz (ein Prozess, ein Port, ein Zertifikat) kann mehrere virtuelle Server (VServer) hosten, jeder mit eigenen Kanälen, Gruppen, Banns, Einstellungen und Icons (`data/vservers/<id>/`).

- Adresse: `host` erreicht den Standard-VServer, `host/gaming` einen bestimmten.
- Beim ersten Start gibt der Server einen **Instanz-Schlüssel** aus. Einlösen per Rechtsklick auf den Server → „Instanz-Schlüssel einlösen“. Instanz-Admins haben auf jedem VServer volle Rechte und stehen im Rang über allen VServer-Admins.
- „Instanz verwalten“: VServer anlegen, umbenennen, deaktivieren, löschen (Daten werden nach `vservers/deleted-…` verschoben und nach 30 Tagen endgültig gelöscht, einstellbar mit `keep_deleted_days` in `server.toml`), Admin-Schlüssel erzeugen, Kontingente setzen (max. Nutzer, Kanäle, Audioqualität) und festlegen, ob VServer-Admins umbenennen, ein Server-Passwort setzen und eigene Icons hochladen dürfen.
- Ein bestehender Einzelserver wird beim ersten Start automatisch zum Standard-VServer.
- Einen Instanz-Admin entfernt man, indem man den Dienst stoppt und ihn aus der Datenbank löscht: `sudo sqlite3 /var/lib/private/voicechat/voicechat.db "DELETE FROM instance_admins WHERE uid = '<Kennung>'"`. Gibt es keinen mehr, gibt der Server beim nächsten Start einen neuen Instanz-Schlüssel aus.

### Als Dienst (für den Dauerbetrieb)

```sh
cargo build --release -p voicechat-server
sudo deploy/install-server.sh target/release/voicechat-server [--import-data data]
sudo nano /etc/voicechat/server.toml  # IP, Port, Log, Datenschutz, Startwerte
sudo systemctl restart voicechat-server
journalctl -u voicechat-server -f     # Log
```

Der Dienst läuft unter einem eigenen Wegwerf-Benutzer ohne Rechte in einer systemd-Sandbox: Schreibzugriff nur auf `/var/lib/voicechat`, kein Zugriff auf `/home`, nur IPv4/IPv6-Sockets, Speicher- und Prozesslimits.

Gruppen: **Admin** (alles), **Moderator** (Kanäle verwalten, verschieben, kicken, bannen), **Normal** (sprechen, schreiben). Man kann nur auf Nutzer mit **niedrigerem** Rang einwirken: Moderatoren nicht auf andere Moderatoren, Admins nicht auf andere Admins. Einen Admin entfernt man, indem man den Dienst stoppt und seinen Eintrag löscht: `sudo sqlite3 /var/lib/private/voicechat/voicechat.db "DELETE FROM users WHERE vserver = 1 AND uid = '<Kennung>'"`.

### Dateiablage in Kanälen

Jeder Kanal kann eine Dateiablage mit Ordnern haben (Rechtsklick auf den Kanal → „Dateien …“). Große Dateien werden direkt auf die Platte gestreamt und per SHA-256 geprüft; abgebrochene Downloads lassen sich fortsetzen.

- **Betreiber** (`server.toml`, Abschnitt `[channel_files]`): an/aus für die ganze Instanz, Speicherort, Gesamtgrenze und größte Datei. Liegt der Ordner außerhalb von `/var/lib/voicechat`, muss er beim systemd-Dienst zusätzlich in `ReadWritePaths=` stehen.
- **Instanz-Admin** („Instanz verwalten“): Speicher und größte Datei pro virtuellem Server; 0 MB schaltet die Ablage dort ab.
- **Server-Admin** („Server bearbeiten“): Dateiablage an oder aus.
- **Feste Grenzen:** Ein Nutzer darf höchstens ein Viertel des Speichers belegen, ebenso alle nicht dauerhaften Kanäle zusammen. Ausgenommen ist, wer über seine Servergruppe das Recht „Fremde Dateien verwalten“ hat.
- **Rechte** (Server- und Kanalgruppen): „Dateien sehen und herunterladen“ (Standard für alle), „Dateien hochladen“, „Fremde Dateien verwalten“. Eigene Uploads darf jeder umbenennen und löschen. Die Dateien eines Kanals sieht nur, wer den Kanal betreten darf; bei Kanälen mit Passwort nur, wer darin ist.

### Datenbank

Alle Server-Daten liegen in einer SQLite-Datei, `voicechat.db` im Datenverzeichnis (beim Dienst `/var/lib/private/voicechat/`). Icons, Zertifikat und geteilte Dateien bleiben als Dateien daneben. Daten älterer Versionen (`instance.json`, `server.json`, …) übernimmt der Server beim ersten Start automatisch; die alten Dateien bleiben als `*.json.migrated` liegen. Sichern im laufenden Betrieb: `sudo sqlite3 /var/lib/private/voicechat/voicechat.db ".backup /root/voicechat-sicherung.db"`.

### Schutzmaßnahmen

| Bereich | Maßnahme |
| --- | --- |
| Transport | QUIC mit TLS 1.3; Adressprüfung (Retry), bevor eine Verbindung zählt |
| Identität | ed25519-Signatur; Sicherheitsstufe (Proof of Work, Standard 18) gegen massenhaft erzeugte Identitäten |
| Zugang | öffentlich oder mit Server-Passwort (Vergleich in konstanter Zeit); max. Clients, max. Verbindungen pro IP |
| Missbrauch | Ratenbegrenzung für Steuernachrichten, Chat, Kanal-Aktionen und Sprachpakete; Dauer-Flooder werden getrennt |
| Raten | Fehlversuche bei Server-/Kanal-Passwort und Berechtigungsschlüssel: 5, dann 1 alle 20 s pro IP |
| Speicher | begrenzte Nachrichtengröße und Warteschlangen; wer nicht mitliest, wird getrennt; Kanäle begrenzt |
| Daten | Kanal-Passwörter als Argon2id; Datenordner 700, Dateien 600; nur Nutzer mit Sonderrechten werden gespeichert |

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
