<p align="center"><img src="client/logo/foxwave.svg" width="128" alt="Foxwave logo: fox head with radio waves"></p>
<h1 align="center">Foxwave</h1>
<p align="center">Free voice and text chat for your own server.</p>
<p align="center"><a href="README.md">Deutsch</a> · <b>English</b></p>

Foxwave is for friends, clubs and teams who want to talk without depending on someone else's service. You run the server, everyone else connects with the client.

![The Foxwave client with channels, users and chat](docs/bilder/client.png)

> **Beta:** Foxwave is usable but may still have bugs. Client and server should be the same version. **The user interface is currently only available in German.**

## Features

- **Voice:** low latency, noise suppression, echo cancellation, automatic gain, voice activation or push-to-talk, separate volume for each user
- **Channels:** subchannels, passwords, audio quality per channel, temporary and silent channels, requests to speak
- **Chat:** server, channel and private chat with history, images, files and @mentions
- **File storage:** folders in every channel, interrupted downloads can be resumed
- **Permissions:** server and channel groups, kicks, bans, invite links
- **Several servers:** connected at the same time in tabs; one server can also host several virtual servers
- **Managed from the client:** settings, groups and users without editing configuration files
- **Updates:** Foxwave announces new versions and installs them at the push of a button, every package is signed
- **No account:** no email address, no ads, no tracking

## Installation

All files are on the [releases page](https://github.com/nfsmw15/foxwave/releases).

| | Client | Server |
| --- | --- | --- |
| **Linux** (64-bit) | `.deb` for Ubuntu 22.04+, Linux Mint 21+, Debian 12+ | `foxwave-server-linux-x86_64.tar.gz` |
| **Windows** (64-bit) | `…-setup.exe` | `foxwave-server-windows-x86_64.exe` |

The Windows files do not have a code signing certificate yet, so Windows warns about an unknown publisher. To check that a file is unaltered, compare it with `SHA256SUMS.txt` in the same release ([details](docs/CODE-SIGNING.md)).

## Connecting to a server

The easiest way is an **invite link**: click it, choose a name, done. Without a link, enter the address under "Verbindung" → "Verbinden …". The first time, Foxwave shows the server's fingerprint; compare it with the one the operator gives you.

Your **identity**, a key stored on your computer, is how servers recognise you. Back it up in the settings: if you lose it, no server knows you any more and your permissions are gone.

## Running your own server

```sh
tar xf foxwave-server-linux-x86_64.tar.gz
cd foxwave-server
sudo deploy/install-server.sh ./foxwave-server
sudo journalctl -u foxwave-server | grep key
```

1. Open **UDP port 7744** in your firewall and router.
2. Connect with the client.
3. Redeem the **instance key** from the last output: "Nutzer" → "Instanz-Schlüssel einlösen …". The server is now yours. Don't show the keys to anyone: until they are redeemed, whoever has them can take over the server.

The second key (`privilege key`) makes someone admin of the server without handing over the whole instance. Windows, updates and backups are covered in the [operator guide](docs/BETRIEB.md) (German).

## Security and privacy

The connection between client and server is always encrypted (TLS 1.3). There is **no end-to-end encryption**: whoever runs the server could technically listen in and read messages. Use servers whose operators you trust.

The client only connects to the servers you choose. Once a day it also asks GitHub for a new version; you can turn this off in the settings. Please report vulnerabilities [privately](SECURITY.md).

## More

[Changelog](CHANGELOG.md) · [Operator guide](docs/BETRIEB.md) · [Development](docs/ENTWICKLUNG.md) · [Contributing](CONTRIBUTING.md) (mostly in German)

## License

[GNU AGPL 3.0](LICENSE). You may use, change and share Foxwave. If you distribute a modified version or offer it to others over a network, you must publish its source code too. Licenses of the libraries used: [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt).
