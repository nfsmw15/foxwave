# Herkunft der Pakete / Code signing policy

**Stand:** Die Windows-Dateien sind noch nicht signiert. Eine Signatur ist geplant.

- **Wer baut:** Alle Pakete eines Release entstehen auf GitHub aus dem markierten Stand des Quellcodes, siehe [release.yml](../.github/workflows/release.yml). Auf privaten Rechnern gebaute Dateien werden nicht veröffentlicht.
- **Wer freigibt:** [nfsmw15](https://github.com/nfsmw15) prüft Änderungen und gibt jedes Release von Hand frei.
- **Prüfen:** Jedes Release enthält `SHA256SUMS.txt`. Unter Linux: `sha256sum -c SHA256SUMS.txt --ignore-missing`, unter Windows: `certutil -hashfile DATEI SHA256`.
- **Datenschutz:** Der Client überträgt Daten nur an die Server, mit denen du ihn verbindest. [Was ein Server speichert](BETRIEB.md#was-der-server-über-nutzer-speichert).

---

**Status:** the Windows files are not signed yet; signing is planned. All release packages are built on GitHub from the tagged source code. [nfsmw15](https://github.com/nfsmw15) reviews changes and approves every release by hand. This program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it.
