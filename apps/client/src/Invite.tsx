// Invite links: the plain server link and invites past the server password.
import { useEffect, useState } from "react";
import { api, errorText, type ClientMsg, type InviteInfo, type Snapshot } from "./api";
import { Modal } from "./Dialogs";
import { CopyButton } from "./CopyButton";

const LIFETIMES: { label: string; secs: number | null }[] = [
  { label: "1 Stunde", secs: 3600 },
  { label: "1 Tag", secs: 24 * 3600 },
  { label: "7 Tage", secs: 7 * 24 * 3600 },
  { label: "30 Tage", secs: 30 * 24 * 3600 },
  { label: "Unbegrenzt", secs: null },
];
const USES: { label: string; uses: number | null }[] = [
  { label: "1 Person", uses: 1 },
  { label: "5 Personen", uses: 5 },
  { label: "25 Personen", uses: 25 },
  { label: "Beliebig viele", uses: null },
];

const dateTime = (secs: number | null) =>
  secs === null ? "unbegrenzt" : new Date(secs * 1000).toLocaleString([], { dateStyle: "short", timeStyle: "short" });

function LinkBox({ link }: { link: string | null }) {
  if (!link) return null;
  return (
    <div className="created-key">
      <span className="mono">{link}</span>
      <CopyButton text={link} />
    </div>
  );
}

export function InviteDialog(p: {
  snap: Snapshot;
  invites: InviteInfo[] | null;
  createdToken: string | null;
  onSend: (msg: ClientMsg) => void;
  onClose: () => void;
}) {
  const [plain, setPlain] = useState<string | null>(null);
  const [created, setCreated] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [lifetime, setLifetime] = useState(1);
  const [uses, setUses] = useState(0);
  const [description, setDescription] = useState("");
  const canInvite = p.snap.has_password && p.snap.perms.create_invites;

  useEffect(() => {
    api.makeInviteLink(null).then(setPlain, (e) => setError(errorText(e)));
  }, [p.snap.address]);
  useEffect(() => {
    if (p.createdToken) api.makeInviteLink(p.createdToken).then(setCreated, (e) => setError(errorText(e)));
  }, [p.createdToken]);

  return (
    <Modal title="Einladen" onClose={p.onClose} wide>
      <p className="hint">
        Der Link enthält Adresse und Zertifikat des Servers. Wer ihn öffnet oder in „Verbinden“ einfügt, ist von Anfang an
        sicher mit dem richtigen Server verbunden.
      </p>
      <LinkBox link={plain} />
      {p.snap.has_password && !canInvite && (
        <p className="hint">
          Der Server hat ein Passwort, das Eingeladene zusätzlich brauchen. Links, die das Passwort ersetzen, kann nur
          erzeugen, wer das Recht „Einladungen erstellen“ hat.
        </p>
      )}
      {canInvite && (
        <>
          <h3>Einladung ohne Passwort</h3>
          <p className="hint">
            Wer über diesen Link kommt, braucht das Server-Passwort nicht – auch später nicht, bis das Passwort geändert
            wird.
          </p>
          <div className="key-create">
            <select value={lifetime} onChange={(e) => setLifetime(Number(e.target.value))} title="Gültigkeit">
              {LIFETIMES.map((l, i) => (
                <option key={l.label} value={i}>
                  {l.label}
                </option>
              ))}
            </select>
            <select value={uses} onChange={(e) => setUses(Number(e.target.value))} title="Nutzungen">
              {USES.map((u, i) => (
                <option key={u.label} value={i}>
                  {u.label}
                </option>
              ))}
            </select>
            <input
              placeholder="Beschreibung, z. B. „für Max“"
              maxLength={64}
              value={description}
              onChange={(e) => setDescription(e.target.value)}
            />
            <button
              className="primary"
              onClick={() => {
                p.onSend({
                  CreateInvite: { description, lifetime_secs: LIFETIMES[lifetime].secs, max_uses: USES[uses].uses },
                });
                setDescription("");
              }}
            >
              Erzeugen
            </button>
          </div>
          <LinkBox link={created} />
          {p.invites === null ? (
            <p className="hint">Lade …</p>
          ) : p.invites.length === 0 ? (
            <p className="hint">Keine offenen Einladungen.</p>
          ) : (
            <table className="bans">
              <thead>
                <tr>
                  <th>Beschreibung</th>
                  <th>Von</th>
                  <th>Gültig bis</th>
                  <th>Genutzt</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {p.invites.map((i) => (
                  <tr key={i.token}>
                    <td>{i.description || "–"}</td>
                    <td>{i.created_by || "–"}</td>
                    <td>{dateTime(i.expires_at)}</td>
                    <td>
                      {i.uses}
                      {i.max_uses !== null && ` / ${i.max_uses}`}
                    </td>
                    <td>
                      <button className="small" onClick={() => p.onSend({ DeleteInvite: { token: i.token } })}>
                        Widerrufen
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </>
      )}
      {error && <p className="error">{error}</p>}
      <div className="actions">
        <span className="grow" />
        <button className="primary" onClick={p.onClose}>
          Schließen
        </button>
      </div>
    </Modal>
  );
}
