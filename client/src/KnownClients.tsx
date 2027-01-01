// The client database: everyone who has been on the server.
import { useEffect, useState } from "react";
import type { ClientMsg, KnownClient, Snapshot } from "./api";
import { CloseActions, Modal } from "./Dialogs";
import { CopyButton } from "./CopyButton";

const when = (secs: number) =>
  new Date(secs * 1000).toLocaleString([], { dateStyle: "short", timeStyle: "short" });

export function KnownClientsDialog(p: {
  snap: Snapshot;
  /** The pages received so far for the current search. */
  data: { total: number; entries: KnownClient[] } | null;
  onSearch: (query: string, offset: number) => void;
  onSend: (msg: ClientMsg) => void;
  onClose: () => void;
}) {
  const [query, setQuery] = useState("");
  // Search as you type, a moment after the last key.
  useEffect(() => {
    const t = setTimeout(() => p.onSearch(query, 0), 250);
    return () => clearTimeout(t);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [query]);
  const showIp = p.data?.entries.some((e) => e.last_ip !== null) ?? false;
  const canAssign = p.snap.perms.assign_groups;
  const myUid = p.snap.clients.find((c) => c.id === p.snap.my_id)?.uid;

  return (
    <Modal title="Nutzerliste" onClose={p.onClose} wide>
      <p className="hint">Alle, die schon einmal auf diesem Server waren – auch wer gerade nicht verbunden ist.</p>
      <input placeholder="Name oder ID suchen …" value={query} onChange={(e) => setQuery(e.target.value)} autoFocus />
      {p.data === null ? (
        <p className="hint">Lade …</p>
      ) : p.data.entries.length === 0 ? (
        <p className="hint">Niemand gefunden.</p>
      ) : (
        <div className="table-scroll">
          <table className="bans known-clients">
            <thead>
              <tr>
                <th />
                <th>Name</th>
                <th>ID</th>
                <th>Gruppe</th>
                <th>Zuerst</th>
                <th>Zuletzt</th>
                <th>Besuche</th>
                {showIp && <th>Letzte IP</th>}
              </tr>
            </thead>
            <tbody>
              {p.data.entries.map((c) => (
                <tr key={c.uid}>
                  <td>
                    <span className={c.online ? "dot online" : "dot offline"} title={c.online ? "Verbunden" : "Nicht verbunden"} />
                  </td>
                  <td>{c.nickname}</td>
                  <td className="uid-cell">
                    <div>
                      <span className="mono" title={c.uid}>
                        {c.uid.slice(0, 10)}…
                      </span>
                      <CopyButton text={c.uid} />
                    </div>
                  </td>
                  <td>
                    {canAssign && c.uid !== myUid ? (
                      <select
                        value={c.group}
                        onChange={(e) => {
                          p.onSend({ SetUserGroup: { uid: c.uid, group: Number(e.target.value) } });
                          p.onSearch(query, 0);
                        }}
                      >
                        {p.snap.groups.map((g) => (
                          <option key={g.id} value={g.id} disabled={!g.assignable}>
                            {g.name}
                          </option>
                        ))}
                      </select>
                    ) : (
                      (p.snap.groups.find((g) => g.id === c.group)?.name ?? "–")
                    )}
                  </td>
                  <td>{when(c.first_seen)}</td>
                  <td>{c.online ? "jetzt" : when(c.last_seen)}</td>
                  <td>{c.connections}</td>
                  {showIp && <td className="mono">{c.last_ip || "–"}</td>}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      {p.data && p.data.entries.length < p.data.total && (
        <button className="small" onClick={() => p.onSearch(query, p.data!.entries.length)}>
          Weitere laden ({p.data.total - p.data.entries.length} übrig)
        </button>
      )}
      <CloseActions onClose={p.onClose} />
    </Modal>
  );
}
