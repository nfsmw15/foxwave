// Settings section: several identities, backups (export/import).
import { useEffect, useState } from "react";
import { api, errorText, type IdentityView } from "./api";
import { CopyButton } from "./CopyButton";

type Pending =
  | { kind: "create"; name: string }
  | { kind: "rename"; id: string; name: string }
  | { kind: "export"; id: string; password: string; repeat: string }
  | { kind: "import"; path: string; password: string; wrong: boolean }
  | { kind: "delete"; id: string }
  | null;

export function IdentitiesSection(p: { onDefaultChanged: (id: string) => void }) {
  const [list, setList] = useState<IdentityView[] | null>(null);
  const [pending, setPending] = useState<Pending>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<{ error: boolean; text: string } | null>(null);

  const reload = () => api.listIdentities().then(setList, (e) => setMessage({ error: true, text: errorText(e) }));
  useEffect(() => {
    reload();
  }, []);

  const run = async (f: () => Promise<unknown>, done?: string) => {
    setBusy(true);
    setMessage(null);
    try {
      await f();
      setPending(null);
      if (done) setMessage({ error: false, text: done });
      await reload();
    } catch (e) {
      setMessage({ error: true, text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };

  const importFile = async (path: string, password: string | null) => {
    setBusy(true);
    setMessage(null);
    try {
      await api.importIdentity(path, password);
      setPending(null);
      setMessage({ error: false, text: "Identität eingelesen" });
      await reload();
    } catch (e) {
      const text = errorText(e);
      if (text === "PASSWORD_NEEDED" || text === "WRONG_PASSWORD")
        setPending({ kind: "import", path, password: "", wrong: text === "WRONG_PASSWORD" });
      else setMessage({ error: true, text });
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <p className="hint">
        Deine Identität ist dein Schlüssel: Server erkennen dich daran wieder und hängen Gruppen und Rechte daran.
        Sichere sie, bevor du den PC neu aufsetzt – mit der Sicherung kannst du sie auch auf einem zweiten Rechner
        nutzen. Welche Identität ein Server bekommt, stellst du bei den Favoriten ein.
      </p>
      {list === null ? (
        <p className="hint">Lade …</p>
      ) : (
        <ul className="member-list identity-list">
          {list.map((i) => (
            <li key={i.id}>
              <label className="check" title="Standard für Server ohne eigene Auswahl">
                <input
                  type="radio"
                  checked={i.is_default}
                  onChange={() =>
                    run(async () => {
                      await api.setDefaultIdentity(i.id);
                      p.onDefaultChanged(i.id);
                    })
                  }
                />
              </label>
              {pending?.kind === "rename" && pending.id === i.id ? (
                <input
                  autoFocus
                  value={pending.name}
                  maxLength={48}
                  onChange={(e) => setPending({ ...pending, name: e.target.value })}
                  onKeyDown={(e) => e.key === "Enter" && run(() => api.renameIdentity(i.id, pending.name))}
                  onBlur={() => run(() => api.renameIdentity(i.id, pending.name))}
                />
              ) : (
                <span className="member-name" title="Doppelklick zum Umbenennen" onDoubleClick={() => setPending({ kind: "rename", id: i.id, name: i.name })}>
                  {i.name}
                  {i.is_default && <span className="hint"> (Standard)</span>}
                </span>
              )}
              <span className="mono member-uid" title={i.uid}>
                {i.uid.slice(0, 12)}…
              </span>
              <CopyButton text={i.uid} />
              <span className="hint" title="Sicherheitsstufe">
                Stufe {i.security_level}
              </span>
              <button className="small" onClick={() => setPending({ kind: "export", id: i.id, password: "", repeat: "" })}>
                Sichern …
              </button>
              {i.id !== "standard" && !i.is_default ? (
                <button className="small" title="Löschen" onClick={() => setPending({ kind: "delete", id: i.id })}>
                  −
                </button>
              ) : (
                <span />
              )}
            </li>
          ))}
        </ul>
      )}
      <div className="member-buttons">
        <button className="small" disabled={busy} onClick={() => setPending({ kind: "create", name: "" })}>
          + Neue Identität
        </button>
        <button
          className="small"
          disabled={busy}
          onClick={async () => {
            const path = await api.pickIdentityFile().catch(() => null);
            if (path) importFile(path, null);
          }}
        >
          Identität einlesen …
        </button>
      </div>

      {pending?.kind === "create" && (
        <div className="info-box">
          <label>
            Name der neuen Identität
            <input
              autoFocus
              value={pending.name}
              maxLength={48}
              placeholder="z. B. Clan oder Arbeit"
              onChange={(e) => setPending({ ...pending, name: e.target.value })}
            />
          </label>
          <div className="member-buttons">
            <button className="small primary" disabled={busy} onClick={() => run(() => api.createIdentity(pending.name))}>
              {busy ? "Erzeuge …" : "Anlegen"}
            </button>
            <button className="small" onClick={() => setPending(null)}>
              Abbrechen
            </button>
          </div>
        </div>
      )}
      {pending?.kind === "export" && (
        <div className="info-box">
          <p>
            Wer die Sicherungsdatei hat, kann sich als du ausgeben. Mit einem Passwort ist sie verschlüsselt (empfohlen).
          </p>
          <div className="grid">
            <label>
              Passwort (optional)
              <input
                type="password"
                autoFocus
                value={pending.password}
                onChange={(e) => setPending({ ...pending, password: e.target.value })}
              />
            </label>
            <label>
              Wiederholen
              <input
                type="password"
                value={pending.repeat}
                onChange={(e) => setPending({ ...pending, repeat: e.target.value })}
              />
            </label>
          </div>
          {pending.password !== pending.repeat && <p className="error">Die Passwörter sind verschieden.</p>}
          <div className="member-buttons">
            <button
              className="small primary"
              disabled={busy || pending.password !== pending.repeat}
              onClick={() =>
                run(async () => {
                  const saved = await api.exportIdentity(pending.id, pending.password || null);
                  if (!saved) throw new Error("Abgebrochen");
                }, "Identität gesichert")
              }
            >
              Datei speichern …
            </button>
            <button className="small" onClick={() => setPending(null)}>
              Abbrechen
            </button>
          </div>
        </div>
      )}
      {pending?.kind === "import" && (
        <div className="info-box">
          <label>
            {pending.wrong ? "Falsches Passwort – noch einmal:" : "Die Datei ist geschützt. Passwort:"}
            <input
              type="password"
              autoFocus
              value={pending.password}
              onChange={(e) => setPending({ ...pending, password: e.target.value })}
              onKeyDown={(e) => e.key === "Enter" && importFile(pending.path, pending.password)}
            />
          </label>
          <div className="member-buttons">
            <button className="small primary" disabled={busy} onClick={() => importFile(pending.path, pending.password)}>
              Einlesen
            </button>
            <button className="small" onClick={() => setPending(null)}>
              Abbrechen
            </button>
          </div>
        </div>
      )}
      {pending?.kind === "delete" && (
        <div className="warning">
          <p>
            Die Identität „{list?.find((i) => i.id === pending.id)?.name}“ wird endgültig gelöscht. Ohne Sicherung verlierst
            du damit deine Gruppen und Rechte auf den Servern, die sie kennen.
          </p>
          <div className="member-buttons">
            <button className="small danger" disabled={busy} onClick={() => run(() => api.deleteIdentity(pending.id))}>
              Endgültig löschen
            </button>
            <button className="small" onClick={() => setPending(null)}>
              Abbrechen
            </button>
          </div>
        </div>
      )}
      {message && <p className={message.error ? "error" : "hint"}>{message.text}</p>}
    </>
  );
}
