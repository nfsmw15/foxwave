# Herkunft der Pakete / Code signing policy

**Stand:** Die Windows-Dateien haben noch kein Zertifikat, das Windows kennt. Das ist geplant. Davon unabhängig sind alle Updates mit einem eigenen Schlüssel signiert.

- **Wer baut:** Alle Pakete eines Release entstehen auf GitHub aus dem markierten Stand des Quellcodes, siehe [release.yml](../.github/workflows/release.yml). Auf privaten Rechnern gebaute Dateien werden nicht veröffentlicht.
- **Wer freigibt:** [nfsmw15](https://github.com/nfsmw15) prüft Änderungen und gibt jedes Release von Hand frei.
- **Prüfen:** Jedes Release enthält `SHA256SUMS.txt`. Unter Linux: `sha256sum -c SHA256SUMS.txt --ignore-missing`, unter Windows: `certutil -hashfile DATEI SHA256`.
- **Updates:** Der Client installiert ein Update nur, wenn es mit dem Schlüssel des Projekts signiert ist, und nur als genau die Version, für die es signiert wurde. Ohne Zustimmung installiert er nichts.
- **Datenschutz:** Der Client überträgt Daten nur an die Server, mit denen du ihn verbindest. Für die Suche nach Updates fragt er einmal am Tag bei GitHub nach, was sich in den Einstellungen abschalten lässt. [Was ein Server speichert](BETRIEB.md#was-der-server-über-nutzer-speichert).

---

**Status:** the Windows files do not have a code signing certificate yet; this is planned. Updates are signed with the project's own key, and the client refuses anything else. All release packages are built on GitHub from the tagged source code. [nfsmw15](https://github.com/nfsmw15) reviews changes and approves every release by hand. This program only transfers information to the servers the user connects to. Once a day it asks GitHub for a new version, which can be turned off in the settings.
