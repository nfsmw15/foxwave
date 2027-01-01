<p align="center"><img src="client/logo/foxwave.svg" width="128" alt="Foxwave-Logo: Fuchskopf mit Funkwellen"></p>
<h1 align="center">Foxwave</h1>
<p align="center">Freier Sprach- und Textchat für deinen eigenen Server.</p>
<p align="center"><b>Deutsch</b> · <a href="README.en.md">English</a></p>

Foxwave ist für alle, die mit Freunden, im Verein oder im Team reden wollen, ohne sich an einen fremden Dienst zu binden. Du betreibst den Server selbst, die anderen verbinden sich mit dem Client.

![Der Foxwave-Client mit Kanälen, Nutzern und Chat](docs/bilder/client.png)

> **Beta:** Foxwave ist benutzbar, kann aber noch Fehler haben. Client und Server sollten dieselbe Version haben.

## Was Foxwave kann

- **Sprache:** geringe Verzögerung, Rauschunterdrückung, Echounterdrückung, automatische Lautstärke, Sprachaktivierung oder Push-to-Talk, Lautstärke für jeden Nutzer einzeln
- **Kanäle:** Unterkanäle, Passwörter, Audioqualität pro Kanal, temporäre und stille Kanäle, Wortmeldungen
- **Chat:** Server-, Kanal- und Privatchat mit Verlauf, Bildern, Dateien und @Erwähnungen
- **Dateiablage:** Ordner in jedem Kanal, abgebrochene Downloads lassen sich fortsetzen
- **Rechte:** Server- und Kanalgruppen, Kicks, Banns, Einladungslinks
- **Mehrere Server:** in Tabs gleichzeitig verbunden; ein Server kann außerdem mehrere virtuelle Server beherbergen
- **Verwaltung im Client:** Einstellungen, Gruppen und Nutzer ohne Konfigurationsdateien
- **Updates:** Foxwave meldet neue Versionen und installiert sie auf Knopfdruck, jedes Paket ist signiert
- **Kein Konto:** keine E-Mail-Adresse, keine Werbung, keine Auswertung deines Verhaltens

## Installieren

Alle Dateien gibt es unter [Releases](https://github.com/nfsmw15/foxwave/releases).

| | Client | Server |
| --- | --- | --- |
| **Linux** (64 Bit) | `.deb` für Ubuntu ab 22.04, Linux Mint ab 21, Debian ab 12 | `foxwave-server-linux-x86_64.tar.gz` |
| **Windows** (64 Bit) | `…-setup.exe` | `foxwave-server-windows-x86_64.exe` |

Die Windows-Dateien haben noch kein Zertifikat, das Windows kennt, deshalb warnt Windows beim Start vor einem unbekannten Herausgeber. Ob eine Datei unverändert ist, zeigt der Vergleich mit `SHA256SUMS.txt` im selben Release ([so geht es](docs/CODE-SIGNING.md)).

## Mit einem Server verbinden

Am einfachsten geht es mit einem **Einladungslink**: anklicken, Namen wählen, fertig. Ohne Link trägst du unter „Verbindung“ → „Verbinden …“ die Adresse ein. Beim ersten Mal zeigt Foxwave den Fingerabdruck des Servers; vergleiche ihn mit dem, den dir der Betreiber nennt.

Dein Ausweis auf allen Servern ist deine **Identität**, ein Schlüssel auf deinem Rechner. Sichere sie in den Einstellungen: Geht sie verloren, kennt dich kein Server mehr, und deine Rechte sind weg.

## Eigenen Server starten

```sh
tar xf foxwave-server-linux-x86_64.tar.gz
cd foxwave-server
sudo deploy/install-server.sh ./foxwave-server
sudo journalctl -u foxwave-server | grep key
```

1. Gib **UDP-Port 7744** in Firewall und Router frei.
2. Verbinde dich mit dem Client.
3. Löse den **Instanz-Schlüssel** aus der letzten Ausgabe ein: „Nutzer“ → „Instanz-Schlüssel einlösen …“. Damit gehört der Server dir. Zeig die Schlüssel niemandem: Wer sie hat, kann den Server übernehmen, solange sie nicht eingelöst sind.

Der zweite Schlüssel (`privilege key`) macht jemanden zum Admin des Servers, ohne ihm die ganze Instanz zu geben. Mehr dazu, zu Windows, Updates und Sicherungen steht unter [Server betreiben](docs/BETRIEB.md).

## Sicherheit und Datenschutz

Die Verbindung zwischen Client und Server ist immer verschlüsselt (TLS 1.3). Eine **Ende-zu-Ende-Verschlüsselung gibt es nicht**: Wer den Server betreibt, könnte technisch mithören und Nachrichten lesen. Nutze also Server, deren Betreiber du vertraust.

Der Client verbindet sich nur mit den Servern, die du auswählst. Einmal am Tag fragt er außerdem bei GitHub nach einer neuen Version; das lässt sich in den Einstellungen abschalten. Was ein Server speichert, steht unter [Server betreiben](docs/BETRIEB.md#was-der-server-über-nutzer-speichert). Sicherheitslücken bitte [vertraulich melden](SECURITY.md).

## Mehr

[Änderungen](CHANGELOG.md) · [Server betreiben](docs/BETRIEB.md) · [Entwicklung](docs/ENTWICKLUNG.md) · [Mitmachen](CONTRIBUTING.md)

## Lizenz

[GNU AGPL 3.0](LICENSE). Du darfst Foxwave nutzen, ändern und weitergeben. Gibst du eine geänderte Fassung weiter oder bietest sie anderen über das Netz an, musst du auch ihren Quellcode offenlegen. Lizenzen der verwendeten Bibliotheken: [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt).
