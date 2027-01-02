# Änderungen

Das Neueste steht oben. „Protokoll“ nennt die Version der Verbindung: Client und Server müssen dieselbe haben.

## 1.0.0-beta.7 (2. Januar 2027) · Protokoll 23

Client und Server müssen gemeinsam auf beta.7 aktualisiert werden; beta.6 und älter (Protokoll 22) passen nicht mehr dazu. **Das ist der letzte Pflicht-Gleichschritt:** Ab beta.7 können sich neuere und ältere Versionen miteinander verbinden — es fehlen dann nur die jeweils neueren Funktionen. So lässt sich künftig etwa der eigene Server aktualisieren, ohne dass alle Clients sofort nachziehen müssen. Der Datenordner muss diesmal nicht gesichert werden, an der Datenbank ändert sich nichts.

- **Versionen müssen nicht mehr exakt übereinstimmen.** Beim Verbinden handeln Server und Client aus, was beide beherrschen. Kennt eine Seite eine neuere Nachricht noch nicht, überspringt sie sie, statt die Verbindung abzubrechen. Unter der Haube; im Alltag merkt man nur, dass ein Update nicht mehr alle auf einmal zwingt

## 1.0.0-beta.6 (2. Januar 2027) · Protokoll 22

Passt zu Clients und Servern ab beta.5, es muss nicht alles gleichzeitig aktualisiert werden. Vor dem Server-Update den Datenordner sichern: Ältere Server öffnen die Datenbank danach nicht mehr.

- Rechtsklick auf die freie Fläche unter den Kanälen öffnet das Server-Menü, „Kanal erstellen …“ steht dort ganz oben
- **Neues Recht „Temporäre Unterkanäle erstellen“.** Wer nur temporäre Kanäle erstellen darf, kann das jetzt ganz oben und im eigenen Kanal, aber nicht mehr in jedem fremden. Freigeben lässt es sich je Gruppe oder in einzelnen Kanälen. Dafür muss der Server aktualisiert werden, Clients ab beta.5 passen weiter dazu
- **Status aus Spielen und Programmen** (Einstellungen → Spielstatus, ab Werk aus): Steam-Spiele erkennt Foxwave von selbst, andere Spiele und Programme lassen sich mit Namen oder eigenem Text eintragen. Läuft nichts mehr, steht dort wieder der eigene Status. Gesucht wird nur auf dem eigenen Computer
- Infobereich: schlichte Symbole statt großer Knöpfe. Die Kanalbeschreibung lässt sich auch per Rechtsklick auf den Kanal öffnen
- „Über mich“ im Profil hat denselben Editor wie die Kanalbeschreibung, mit Farben, Listen und Links
- Wer bannen darf, sieht im Infobereich eines Nutzers, ob er über IPv4 oder IPv6 verbunden ist, samt Adresse
- Foxwave lässt sich aus der Taskleiste ausblenden (Einstellungen → Allgemein), dann ist es nur noch im Systembereich neben der Uhr zu sehen
- Im Fenster „Mit Server verbinden“ verbindet ein Doppelklick auf einen gespeicherten Server sofort
- Trenner können nicht mehr temporär sein. Wer nur temporäre Kanäle erstellen darf, bekommt die Auswahl „Trenner“ nicht mehr angezeigt
- IPv6-Adressen in eckigen Klammern gehen auch ohne Port

## 1.0.0-beta.5 (1. Januar 2027) · Protokoll 22

Client und Server müssen zusammen aktualisiert werden. Vorher den Datenordner des Servers sichern: Ältere Server öffnen die Datenbank danach nicht mehr.

- **Infobereich:** Ein Klick auf Kanal, Nutzer oder Server zeigt rechts alles Wichtige dazu. Der Chat sitzt darunter oder über die ganze Breite (Einstellungen → Darstellung), die Grenze lässt sich verschieben
- **Kanalbeschreibungen** mit Überschriften, Farben, Listen, Zitaten und Links; der Editor zeigt sofort das Ergebnis
- **Trenner frei gestalten:** beliebige Zeichen zum Auffüllen, Farbe, fett, kursiv und Großbuchstaben
- Kanal-Icons können eine eigene Farbe haben, und neben dem Kanal steht, wie viele Leute darin sind
- Das Thema steht im Infobereich statt neben dem Kanalnamen
- Verbinden klappt auch, wenn IPv6 eingerichtet ist, aber nicht funktioniert: Der Client probiert dann gleich IPv4
- Passen Client und Server nicht zusammen, sagt Foxwave jetzt richtig, welche Seite aktualisiert werden muss
- Favoriten lassen sich unter Linux in Ordner ziehen, oder per Rechtsklick verschieben. Einen Server erneut hinzuzufügen wirft ihn nicht mehr aus seinem Ordner
- Das Installationsskript für den Server zeigt die Admin-Schlüssel nicht mehr an und warnt davor, sie weiterzugeben

## 1.0.0-beta.4 (1. Januar 2027) · Protokoll 21

- Der Client hängt sich nicht mehr auf, wenn er sich nach einem Verbindungsabbruch neu verbindet
- Der Server meldet sich beim Beenden ab: Clients merken es sofort statt erst nach 30 Sekunden und verbinden sich neu, sobald er wieder da ist
- Helles Farbschema: Die großen Flächen waren dunkel und die Schrift darauf kaum lesbar
- Einstellungen und andere Fenster öffnen sich mittig über Foxwave statt auf dem Hauptmonitor
- Anleitung für Betreiber: Bilder und Dateien aus privaten Chats liegen auf dem Server

## 1.0.0-beta.3 (1. Januar 2027) · Protokoll 21

- Server unter Windows: Die Daten liegen jetzt immer im Ordner `data` neben dem Programm, egal von wo es gestartet wird. Liegen sie nur am bisherigen Ort, bleiben sie dort
- Der Server zeigt beim Start, welchen Datenordner er benutzt, und sagt deutlich, wenn er leer neu anfängt
- Abhängigkeiten aktualisiert, drei nicht mehr gepflegte oder fehlerhafte Pakete sind weg
- Anleitung: Server unter Windows aktualisieren und sichern

## 1.0.0-beta.2 (1. Januar 2027) · Protokoll 21

- **Updates:** Foxwave meldet neue Versionen und installiert sie auf Knopfdruck. Die Suche fragt einmal am Tag bei GitHub nach und lässt sich in den Einstellungen abschalten
- Abhängigkeiten aktualisiert (Sicherheitskorrektur in zbus)
- Betreiber sehen im Client, wenn auf ihrem Server eine alte Version läuft
- Neues Logo: ein Fuchs mit Funkwellen, als Programmsymbol, neben der Uhr und unter „Über Foxwave“
- Symbol neben der Uhr: grau ohne Verbindung; der Punkt für neue Nachrichten ist jetzt blau statt orange
- Pakete enthalten eine Beschreibung
- Neue Anleitungen für Nutzer, Betreiber und Entwickler

## 1.0.0-beta.1 (1. Januar 2027) · Protokoll 21

Erste Beta. Aus „VoiceChat“ wird **Foxwave**.

- Client und Server übernehmen die Daten von VoiceChat: Einstellungen, Identitäten, Favoriten, Chatverläufe, Rechte und Zertifikat
- Einladungslinks beginnen mit `foxwave://`; alte mit `voicechat://` gelten weiter

Umstieg unter Windows: Foxwave installieren, einmal starten und erst danach VoiceChat deinstallieren.

---

# Alpha (als „VoiceChat“)

## 0.24 (22. Oktober bis 1. Januar) · Protokoll 21

- Dateiablage in Kanälen mit Ordnern, Rechten und fortsetzbaren Downloads; ein Nutzer belegt höchstens ein Viertel des Speichers
- Ausführliche Sicherheitsprüfung mit vielen Korrekturen in Client und Server
- Windows: Der Client bleibt nicht mehr stehen, wenn sich ein Fenster öffnet; Ziehen mit der Maus geht; der Server nimmt auch IPv4 an
- Linux: Das Fenster bleibt mit manchen Grafiktreibern nicht mehr leer
- Daten gelöschter virtueller Server verschwinden nach 30 Tagen

## 0.20 bis 0.23 (21. bis 22. Oktober 2026)

- Mehrere Identitäten, mit Sicherung (0.20)
- Konfigurationsdatei `server.toml` (0.20.5), Datenbank statt einzelner Dateien (0.21)
- Chat-Nachrichten bearbeiten und löschen (0.22)
- Temporäre Kanäle und Kanäle bis zum Neustart (0.23)

## 0.12 bis 0.19 (19. bis 21. Oktober 2026)

- Mehrere Server gleichzeitig in Tabs (0.12), große Dialoge als eigene Fenster (0.13)
- Symbole und Mitgliederlisten für Gruppen, Kanalgruppen (0.14 bis 0.16)
- Kanäle verschieben, Favoriten in Ordnern (0.17), Nutzerliste (0.18)
- Tastenkürzel und helles Farbschema (0.19)

## Bis 0.11 (16. bis 18. Oktober 2026)

- Server, Client und Sprache mit Rauschunterdrückung, Echounterdrückung und automatischer Lautstärke
- Gruppen und Rechte, Banns, Einladungslinks, virtuelle Server
- Chatverlauf, @Erwähnungen, Bilder und Dateien im Chat
- Sprechrechte pro Kanal, Profile, Symbol neben der Uhr
