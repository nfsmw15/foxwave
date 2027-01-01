# Foxwave-Server betreiben

Kurzfassung und Downloads stehen in der [README](../README.md).

## Installation unter Linux

Gebraucht wird ein Linux mit systemd. Das Archiv `foxwave-server-linux-x86_64.tar.gz` enthält den Server und das Installationsskript:

```sh
tar xf foxwave-server-linux-x86_64.tar.gz
cd foxwave-server
sudo deploy/install-server.sh ./foxwave-server
```

Das Skript richtet den Dienst `foxwave-server` ein, startet ihn und gibt bei aktiver `ufw`-Firewall den Port frei. **Zum Aktualisieren** dasselbe mit dem neuen Archiv wiederholen; Daten und Einstellungen bleiben erhalten. Eine alte Installation namens `voicechat-server` wird dabei übernommen.

```sh
sudo nano /etc/foxwave/server.toml    # Adresse, Port, Log, Datenschutz, Dateiablage
sudo systemctl restart foxwave-server # Änderungen übernehmen
journalctl -u foxwave-server -f       # Log ansehen
```

Jeder Eintrag ist in [server.toml.example](../deploy/server.toml.example) erklärt. Mit `--import-data ORDNER` übernimmt das Skript die Daten eines von Hand gestarteten Servers.

Der Dienst läuft unter einem eigenen Benutzer ohne Rechte in einer systemd-Sandbox: Schreibzugriff nur auf `/var/lib/foxwave`, kein Zugriff auf `/home`, nur IPv4/IPv6-Sockets, Speicher- und Prozesslimits.

## Installation unter Windows

`foxwave-server-windows-x86_64.exe` in einen eigenen Ordner legen und dort in der Eingabeaufforderung starten. Die Daten landen im Ordner `data` neben dem Programm; der genaue Pfad steht beim Start im Fenster (`data directory`). Fragt die Windows-Firewall nach, den Zugriff erlauben. Einen Windows-Dienst gibt es noch nicht, der Server läuft nur, solange das Fenster offen ist. Zum Beenden **Strg+C** drücken.

**Zum Aktualisieren** den Server beenden, den ganzen Ordner als Sicherung kopieren und die `.exe` durch die neue ersetzen. Eine Datenbank namens `voicechat.db` wird dabei übernommen. Die Dateien mit `-wal` am Ende gehören zur Datenbank: Immer den ganzen Ordner kopieren, nie nur die `.db`.

Steht beim Start `no server data there yet`, obwohl es schon einen Server gab, sucht er am falschen Ort. Dann beenden und den richtigen Ordner angeben: `foxwave-server-windows-x86_64.exe --data-dir "C:\Pfad\zu\data"`.

## Erreichbarkeit

Der Server braucht **nur UDP-Port 7744** (IPv4 und IPv6). Steht er zu Hause, muss der Router diesen Port an den Rechner weiterleiten.

## Die zwei Schlüssel

Beim ersten Start stehen zwei Schlüssel im Log. Jeder gilt einmal, danach ist er verbraucht.

| Schlüssel | Im Log | Im Client einlösen | Wofür |
| --- | --- | --- | --- |
| **Instanz-Schlüssel** | `instance key` | „Nutzer“ → „Instanz-Schlüssel einlösen …“ | Für den Betreiber. Volle Rechte auf allen virtuellen Servern, darf virtuelle Server anlegen und begrenzen. |
| **Berechtigungsschlüssel** | `privilege key` | „Nutzer“ → „Berechtigungsschlüssel einlösen …“ | Macht jemanden zum Admin des Standard-Servers, ohne Rechte an der Instanz. |

Betreibst du den Server selbst, nimm den Instanz-Schlüssel. Den Berechtigungsschlüssel kannst du jemand anderem geben. Weitere Berechtigungsschlüssel erzeugen Admins im Client.

Solange es keinen Admin gibt, kann jeder mit dem Schlüssel einer werden. Löse ihn deshalb gleich ein und gib das Log nicht weiter. Das Installationsskript zeigt die Schlüssel nicht an, sondern nur den Befehl dafür: `sudo journalctl -u foxwave-server | grep key`.

## Einstellungen

Name, Beschreibung, Passwort und Limits ändert ein Admin im Client unter **„Server bearbeiten“**, das wirkt sofort. Die Werte unter `[new_server]` in `server.toml`, die Kommandozeile (`--help`) und die Umgebungsvariablen `FOXWAVE_…` sind dafür nur Startwerte beim allerersten Start.

Ohne Passwort ist der Server öffentlich: Jeder, der die Adresse kennt, darf herein.

## Gruppen und Rechte

Vorgegeben sind **Admin** (alles), **Moderator** (Kanäle verwalten, verschieben, kicken, bannen) und **Normal** (sprechen, schreiben). Eigene Gruppen sowie Kanalgruppen mit Rechten für einzelne Kanäle legt man im Client an.

Man kann nur auf Nutzer mit **niedrigerem** Rang einwirken: Moderatoren nicht auf andere Moderatoren, Admins nicht auf andere Admins. Einen Admin entfernt man bei gestopptem Dienst in der Datenbank:

```sh
sudo sqlite3 /var/lib/private/foxwave/foxwave.db "DELETE FROM users WHERE vserver = 1 AND uid = '<Kennung>'"
```

## Virtuelle Server

Eine Instanz (ein Prozess, ein Port, ein Zertifikat) kann mehrere virtuelle Server (VServer) hosten, jeder mit eigenen Kanälen, Gruppen, Banns, Einstellungen und Icons (`data/vservers/<id>/`).

- Adresse: `host` erreicht den Standard-VServer, `host/gaming` einen bestimmten.
- Instanz-Admins haben auf jedem VServer volle Rechte und stehen im Rang über allen VServer-Admins.
- „Instanz verwalten“: VServer anlegen, umbenennen, deaktivieren, löschen (Daten werden nach `vservers/deleted-…` verschoben und nach 30 Tagen endgültig gelöscht, einstellbar mit `keep_deleted_days` in `server.toml`), Admin-Schlüssel erzeugen, Kontingente setzen (max. Nutzer, Kanäle, Audioqualität) und festlegen, ob VServer-Admins umbenennen, ein Server-Passwort setzen und eigene Icons hochladen dürfen.
- Ein bestehender Einzelserver wird beim ersten Start automatisch zum Standard-VServer.
- Einen Instanz-Admin entfernt man, indem man den Dienst stoppt und ihn aus der Datenbank löscht: `sudo sqlite3 /var/lib/private/foxwave/foxwave.db "DELETE FROM instance_admins WHERE uid = '<Kennung>'"`. Gibt es keinen mehr, gibt der Server beim nächsten Start einen neuen Instanz-Schlüssel aus.

## Dateiablage in Kanälen

Jeder Kanal kann eine Dateiablage mit Ordnern haben (Rechtsklick auf den Kanal → „Dateien …“). Große Dateien werden direkt auf die Platte gestreamt und per SHA-256 geprüft; abgebrochene Downloads lassen sich fortsetzen.

- **Betreiber** (`server.toml`, Abschnitt `[channel_files]`): an/aus für die ganze Instanz, Speicherort, Gesamtgrenze und größte Datei. Liegt der Ordner außerhalb von `/var/lib/foxwave`, muss er beim systemd-Dienst zusätzlich in `ReadWritePaths=` stehen.
- **Instanz-Admin** („Instanz verwalten“): Speicher und größte Datei pro virtuellem Server; 0 MB schaltet die Ablage dort ab.
- **Server-Admin** („Server bearbeiten“): Dateiablage an oder aus.
- **Feste Grenzen:** Ein Nutzer darf höchstens ein Viertel des Speichers belegen, ebenso alle nicht dauerhaften Kanäle zusammen. Ausgenommen ist, wer über seine Servergruppe das Recht „Fremde Dateien verwalten“ hat.
- **Rechte** (Server- und Kanalgruppen): „Dateien sehen und herunterladen“ (Standard für alle), „Dateien hochladen“, „Fremde Dateien verwalten“. Eigene Uploads darf jeder umbenennen und löschen. Die Dateien eines Kanals sieht nur, wer den Kanal betreten darf; bei Kanälen mit Passwort nur, wer darin ist.

## Daten und Sicherung

Alle Server-Daten liegen in einer SQLite-Datei, `foxwave.db` im Datenverzeichnis (beim Dienst `/var/lib/private/foxwave/`). Icons, Zertifikat und geteilte Dateien bleiben als Dateien daneben. Daten älterer Versionen (`instance.json`, `server.json`, …) übernimmt der Server beim ersten Start automatisch; die alten Dateien bleiben als `*.json.migrated` liegen.

Die Datenbank im laufenden Betrieb sichern:

```sh
sudo sqlite3 /var/lib/private/foxwave/foxwave.db ".backup /root/foxwave-sicherung.db"
```

Für eine vollständige Sicherung mit Icons, geteilten Dateien und Zertifikat den Dienst kurz stoppen und den ganzen Ordner kopieren. Das **Zertifikat** gehört unbedingt dazu: Mit einem neuen warnen alle Clients, dass sich der Server geändert hat.

### Was der Server über Nutzer speichert

- Kennung (öffentlicher Schlüssel), letzter Nickname, erster und letzter Besuch, Zahl der Verbindungen
- die letzte IP-Adresse; wie lange, bestimmt `keep_ip_days` (Beispieldatei: 30 Tage, 0 = gar nicht)
- Gruppen, Banns und Einladungen
- den Chatverlauf von Server- und Kanalchat, wenn er eingeschaltet ist, und hochgeladene Dateien

Den Text privater Nachrichten leitet der Server nur weiter, gespeichert wird er bei den Clients. **Bilder und Dateien aus privaten Chats liegen dagegen auf dem Server**, unverschlüsselt wie die aus den Kanälen. Sprache speichert er nicht. Eine Ende-zu-Ende-Verschlüsselung gibt es noch nicht: Wer den Server betreibt, könnte beim Weiterleiten technisch mitlesen und mithören.

## Schutzmaßnahmen

| Bereich | Maßnahme |
| --- | --- |
| Transport | QUIC mit TLS 1.3; Adressprüfung (Retry), bevor eine Verbindung zählt |
| Identität | ed25519-Signatur; Sicherheitsstufe (Proof of Work, Standard 18) gegen massenhaft erzeugte Identitäten |
| Zugang | öffentlich oder mit Server-Passwort (Vergleich in konstanter Zeit); max. Clients, max. Verbindungen pro IP |
| Missbrauch | Ratenbegrenzung für Steuernachrichten, Chat, Kanal-Aktionen und Sprachpakete; Dauer-Flooder werden getrennt |
| Raten | Fehlversuche bei Server-/Kanal-Passwort und Berechtigungsschlüssel: 5, dann 1 alle 20 s pro IP |
| Speicher | begrenzte Nachrichtengröße und Warteschlangen; wer nicht mitliest, wird getrennt; Kanäle begrenzt |
| Daten | Kanal-Passwörter als Argon2id; Datenordner 700, Dateien 600 |
