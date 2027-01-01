import { useEffect, useState } from "react";
import {
  api,
  errorText,
  FINGERPRINT_MISMATCH,
  NEW_SERVER,
  type Bookmark,
  type IdentityView,
  type InviteLink,
  type Settings,
} from "./api";
import { Modal } from "./Dialogs";

// "voicechat://": links from before the renaming.
const isLink = (text: string) => /^(foxwave|voicechat):\/\//i.test(text.trim());

export function ConnectDialog(p: {
  /** An invite link to fill in (opened from outside the app). */
  link: InviteLink | null;
  /** The tab in front already has a connection (offer a new tab then). */
  currentConnected: boolean;
  /** Whether "in a new tab" starts ticked (while connected). */
  newTabDefault?: boolean;
  /** Favorite whose connection needs confirming a new server's fingerprint. */
  bookmark?: { bookmark: Bookmark; fingerprint: string };
  settings: Settings;
  onSettings: (s: Settings) => Promise<void>;
  /** The favorite used to connect, if the address matches one. */
  onConnected: (bookmark: Bookmark | null) => void;
  onClose: () => void;
}) {
  const [address, setAddress] = useState(
    p.bookmark?.bookmark.address ?? p.link?.address ?? (p.settings.last_address || "localhost"),
  );
  const [nickname, setNickname] = useState(p.bookmark?.bookmark.nickname || p.settings.nickname);
  const [password, setPassword] = useState(p.bookmark?.bookmark.password ?? "");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [mismatch, setMismatch] = useState<string | null>(null);
  const [newTab, setNewTab] = useState(p.currentConnected && (p.newTabDefault ?? true));
  const [identities, setIdentities] = useState<IdentityView[]>([]);
  const [identity, setIdentity] = useState<string>(p.bookmark?.bookmark.identity ?? "");
  useEffect(() => {
    api.listIdentities().then(setIdentities, () => {});
  }, []);
  const [unknown, setUnknown] = useState<string | null>(p.bookmark?.fingerprint ?? null);
  const [link, setLink] = useState<InviteLink | null>(p.link);

  /** Pasted or opened invite links fill in the address and remember the rest. */
  const changeAddress = async (text: string) => {
    setAddress(text);
    // A fingerprint shown for the previous address must not be trusted for this one.
    setUnknown(null);
    setMismatch(null);
    if (!isLink(text)) {
      if (link && text !== link.address) setLink(null);
      return;
    }
    const parsed = await api.parseLink(text).catch(() => null);
    if (parsed) {
      setAddress(parsed.address);
      setLink(parsed);
      setError(null);
    } else {
      setError("Ungültiger Einladungslink");
    }
  };

  const activeLink = link && link.address === address ? link : null;

  const connect = async () => {
    setBusy(true);
    setError(null);
    setMismatch(null);
    setUnknown(null);
    try {
      await api.connect(address, nickname, password || null, activeLink, newTab, identity || null);
      p.onConnected(p.settings.bookmarks.find((b) => b.address === address) ?? null);
    } catch (e) {
      const text = errorText(e);
      if (text.startsWith(FINGERPRINT_MISMATCH)) setMismatch(text.slice(FINGERPRINT_MISMATCH.length));
      else if (text.startsWith(NEW_SERVER)) setUnknown(text.slice(NEW_SERVER.length));
      else setError(text);
    } finally {
      setBusy(false);
    }
  };

  const trustAndConnect = async () => {
    const fingerprint = mismatch ?? unknown;
    if (!fingerprint) return;
    await api.trustFingerprint(address, fingerprint);
    await connect();
  };

  const saveBookmark = () =>
    p.onSettings({
      ...p.settings,
      // A known server keeps its name, folder, password and default channel.
      bookmarks: p.settings.bookmarks.some((b) => b.address === address)
        ? p.settings.bookmarks.map((b) => (b.address === address ? { ...b, nickname, identity: identity || null } : b))
        : [
            ...p.settings.bookmarks,
            { name: address, address, nickname, password: null, default_channel: null, identity: identity || null },
          ],
    });

  const removeBookmark = (addr: string) =>
    p.onSettings({ ...p.settings, bookmarks: p.settings.bookmarks.filter((b) => b.address !== addr) });

  const valid = address.trim() && nickname.trim() && !isLink(address);

  return (
    <Modal title="Mit Server verbinden" onClose={p.onClose}>
      {p.settings.bookmarks.length > 0 && (
        <div className="bookmarks">
          {p.settings.bookmarks.map((b) => (
            <div key={b.address} className="bookmark">
              <button
                className="link"
                title="Doppelklick zum Verbinden"
                // The first click has already filled in the fields.
                onDoubleClick={() => valid && !busy && connect()}
                onClick={() => {
                  setAddress(b.address);
                  setUnknown(null);
                  setMismatch(null);
                  setNickname(b.nickname || nickname);
                  setPassword(b.password ?? "");
                  setIdentity(b.identity ?? "");
                }}
              >
                {b.name}
              </button>
              <button className="small" title="Lesezeichen entfernen" onClick={() => removeBookmark(b.address)}>
                ×
              </button>
            </div>
          ))}
        </div>
      )}
      <label>
        Serveradresse
        <input
          autoFocus
          value={address}
          placeholder="host, host:7744, host/vserver oder Einladungslink"
          onChange={(e) => changeAddress(e.target.value)}
        />
      </label>
      {activeLink && (
        <p className="hint">
          Einladungslink: {activeLink.fingerprint ? "Zertifikat wird geprüft" : "ohne Zertifikat"}
          {activeLink.invite && " · die Einladung ersetzt das Server-Passwort"}
        </p>
      )}
      <label>
        Nickname
        <input
          value={nickname}
          maxLength={32}
          onChange={(e) => setNickname(e.target.value)}
          onKeyDown={(e) => e.key === "Enter" && valid && !busy && connect()}
        />
      </label>
      <label>
        Server-Passwort (falls nötig)
        <input
          type="password"
          value={password}
          maxLength={128}
          onChange={(e) => setPassword(e.target.value)}
          onKeyDown={(e) => e.key === "Enter" && valid && !busy && connect()}
        />
      </label>
      {identities.length > 1 && (
        <label>
          Identität
          <select value={identity} onChange={(e) => setIdentity(e.target.value)}>
            <option value="">Standard ({identities.find((i) => i.is_default)?.name ?? "…"})</option>
            {identities.map((i) => (
              <option key={i.id} value={i.id}>
                {i.name}
              </option>
            ))}
          </select>
        </label>
      )}
      {p.currentConnected && (
        <label className="check">
          <input type="checkbox" checked={newTab} onChange={(e) => setNewTab(e.target.checked)} />
          In neuem Tab öffnen (die bestehende Verbindung bleibt)
        </label>
      )}
      {error && <p className="error">{error}</p>}
      {mismatch && (
        <div className="warning">
          <p>
            <strong>Achtung:</strong> Der Server weist sich mit einem anderen Zertifikat aus als beim letzten Mal. Das
            passiert, wenn der Server neu aufgesetzt wurde, kann aber auch ein Angriff sein.
          </p>
          <p className="mono">{mismatch}</p>
          <button className="danger" onClick={trustAndConnect} disabled={busy}>
            Neuem Zertifikat vertrauen und verbinden
          </button>
        </div>
      )}
      {unknown && (
        <div className="info-box">
          <p>
            <strong>Erste Verbindung zu diesem Server.</strong> Er weist sich mit diesem Fingerabdruck aus. Wenn du ihn
            vom Betreiber hast, vergleiche ihn – am einfachsten verbindest du über einen Einladungslink, der ihn schon
            enthält.
          </p>
          <p className="mono">{unknown.match(/.{1,8}/g)?.join(" ")}</p>
          <button className="primary" onClick={trustAndConnect} disabled={busy}>
            Vertrauen und verbinden
          </button>
        </div>
      )}
      <div className="actions">
        <button onClick={saveBookmark} disabled={!valid}>
          Als Lesezeichen
        </button>
        <span className="grow" />
        <button onClick={p.onClose}>Abbrechen</button>
        <button className="primary" disabled={!valid || busy} onClick={connect}>
          {busy ? "Verbinde …" : "Verbinden"}
        </button>
      </div>
    </Modal>
  );
}
