// A channel's file storage: folders, uploads and downloads, and the transfer queue.
import { useState } from "react";
import {
  api,
  channelLabel,
  errorText,
  permsIn,
  type ChannelFileInfo,
  type ChannelFilesEvent,
  type ClientMsg,
  type Snapshot,
  type TransferView,
} from "./api";
import { Modal } from "./Dialogs";
import { formatSize } from "./Chat";
import { StatusIcon } from "./icons";

const date = (secs: number) =>
  new Date(secs * 1000).toLocaleString([], { dateStyle: "short", timeStyle: "short" });

const STATE_TEXT: Record<TransferView["state"], string> = {
  queued: "Wartet",
  hashing: "Prüfsumme wird berechnet",
  waiting: "Warte auf Server",
  running: "",
  verifying: "Wird geprüft",
  done: "Fertig",
  failed: "Fehlgeschlagen",
};

type Pending =
  | { kind: "folder"; name: string }
  | { kind: "rename"; id: number; name: string }
  | { kind: "delete"; id: number };

export function FilesDialog(p: {
  snap: Snapshot;
  channel: number;
  data: ChannelFilesEvent | null;
  transfers: TransferView[];
  onSend: (msg: ClientMsg) => void;
  onClose: () => void;
}) {
  const [folder, setFolder] = useState<number | null>(null);
  const [pending, setPending] = useState<Pending | null>(null);
  const [error, setError] = useState<string | null>(null);
  const channel = p.snap.channels.find((c) => c.id === p.channel);
  const perms = permsIn(p.snap, p.channel);
  const myUid = p.snap.clients.find((c) => c.id === p.snap.my_id)?.uid;
  const entries = p.data?.entries ?? [];
  const byId = new Map(entries.map((e) => [e.id, e]));
  // The folder we were in may have been deleted meanwhile.
  const here = folder !== null && byId.get(folder)?.folder ? folder : null;
  const shown = entries
    .filter((e) => e.parent === here)
    .sort((a, b) => Number(b.folder) - Number(a.folder) || a.name.localeCompare(b.name));
  const path: ChannelFileInfo[] = [];
  for (let f = here === null ? undefined : byId.get(here); f; f = f.parent === null ? undefined : byId.get(f.parent)) {
    path.unshift(f);
    if (path.length > 16) break;
  }
  const mayManage = (e: ChannelFileInfo) => perms.manage_files || e.uploader_uid === myUid;
  const run = (msg: ClientMsg) => {
    setPending(null);
    p.onSend(msg);
  };
  const fail = (e: unknown) => setError(errorText(e));

  if (!p.snap.channel_files) {
    return (
      <Modal title="Dateien" onClose={p.onClose} wide>
        <p className="hint">Auf diesem Server gibt es keine Dateiablage.</p>
      </Modal>
    );
  }

  return (
    <Modal title={`Dateien – ${channel ? channelLabel(channel.name) : "Kanal"}`} onClose={p.onClose} wide>
      <div className="files-bar">
        <nav className="crumbs">
          <button className="link" onClick={() => setFolder(null)}>
            {channel ? channelLabel(channel.name) : "Kanal"}
          </button>
          {path.map((f) => (
            <span key={f.id}>
              {" › "}
              <button className="link" onClick={() => setFolder(f.id)}>
                {f.name}
              </button>
            </span>
          ))}
        </nav>
        <span className="grow" />
        {perms.upload_channel_files && (
          <>
            <button onClick={() => setPending({ kind: "folder", name: "" })}>Neuer Ordner</button>
            <button className="primary" onClick={() => api.channelFilesUpload(p.channel, here).catch(fail)}>
              Hochladen …
            </button>
          </>
        )}
      </div>
      {p.data && (
        <p className="hint">
          {formatSize(p.data.used)} von {formatSize(p.data.capacity)} belegt · höchstens {formatSize(p.data.max_file)} pro
          Datei
        </p>
      )}
      {pending?.kind === "folder" && (
        <div className="key-create">
          <input
            autoFocus
            placeholder="Name des Ordners"
            maxLength={128}
            value={pending.name}
            onChange={(e) => setPending({ ...pending, name: e.target.value })}
            onKeyDown={(e) => {
              if (e.key === "Enter" && pending.name.trim())
                run({ CreateFileFolder: { channel: p.channel, parent: here, name: pending.name } });
              if (e.key === "Escape") setPending(null);
            }}
          />
          <button
            className="primary"
            disabled={!pending.name.trim()}
            onClick={() => run({ CreateFileFolder: { channel: p.channel, parent: here, name: pending.name } })}
          >
            Anlegen
          </button>
          <button onClick={() => setPending(null)}>Abbrechen</button>
        </div>
      )}
      <div className="table-scroll files-table">
        {p.data === null ? (
          <p className="hint">Lade …</p>
        ) : shown.length === 0 ? (
          <p className="hint">{here === null ? "In diesem Kanal liegen noch keine Dateien." : "Der Ordner ist leer."}</p>
        ) : (
          <table className="bans">
            <thead>
              <tr>
                <th>Name</th>
                <th>Größe</th>
                <th>Von</th>
                <th>Datum</th>
                <th />
              </tr>
            </thead>
            <tbody>
              {shown.map((e) => (
                <tr
                  key={e.id}
                  className={e.folder ? "folder-row" : undefined}
                  onDoubleClick={() =>
                    e.folder ? setFolder(e.id) : api.channelFilesDownload(p.channel, e).catch(fail)
                  }
                >
                  <td>
                    <div className="file-name-cell">
                    <StatusIcon name={e.folder ? "folder" : "file"} title={e.folder ? "Ordner" : "Datei"} size={15} />
                    {pending?.kind === "rename" && pending.id === e.id ? (
                      <input
                        autoFocus
                        maxLength={128}
                        value={pending.name}
                        onChange={(ev) => setPending({ ...pending, name: ev.target.value })}
                        onKeyDown={(ev) => {
                          if (ev.key === "Enter") run({ RenameChannelFile: { channel: p.channel, id: e.id, name: pending.name } });
                          if (ev.key === "Escape") setPending(null);
                        }}
                        onBlur={() => setPending(null)}
                      />
                    ) : (
                      <span title={e.name}>{e.name}</span>
                    )}
                    </div>
                  </td>
                  <td>{e.folder ? "–" : formatSize(e.size)}</td>
                  <td>{e.uploader_name}</td>
                  <td>{date(e.uploaded_at)}</td>
                  <td className="row-actions">
                    {pending?.kind === "delete" && pending.id === e.id ? (
                      <>
                        {e.folder ? "Mit Inhalt löschen?" : "Löschen?"}
                        <button
                          className="small danger"
                          onClick={() => run({ DeleteChannelFile: { channel: p.channel, id: e.id } })}
                        >
                          Ja
                        </button>
                        <button className="small" onClick={() => setPending(null)}>
                          Nein
                        </button>
                      </>
                    ) : (
                      <>
                        {e.folder ? (
                          <button className="small" onClick={() => setFolder(e.id)}>
                            Öffnen
                          </button>
                        ) : (
                          <button className="small" onClick={() => api.channelFilesDownload(p.channel, e).catch(fail)}>
                            Herunterladen …
                          </button>
                        )}
                        {mayManage(e) && (
                          <>
                            <button
                              className="small"
                              title="Umbenennen"
                              onClick={() => setPending({ kind: "rename", id: e.id, name: e.name })}
                            >
                              <StatusIcon name="edit" title="Umbenennen" size={13} />
                            </button>
                            <button className="small" title="Löschen" onClick={() => setPending({ kind: "delete", id: e.id })}>
                              <StatusIcon name="trash" title="Löschen" size={13} />
                            </button>
                          </>
                        )}
                      </>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>
      <Transfers list={p.transfers} />
      {error && <p className="error">{error}</p>}
    </Modal>
  );
}

/** Uploads and downloads of all servers, newest last. */
export function Transfers({ list }: { list: TransferView[] }) {
  if (list.length === 0) return null;
  const finished = list.some((t) => t.state === "done");
  return (
    <fieldset className="transfers">
      <legend>Übertragungen</legend>
      <ul>
        {list.map((t) => {
          const busy = !["done", "failed"].includes(t.state);
          const pct = t.size ? Math.min(100, (100 * t.done) / t.size) : 0;
          return (
            <li key={t.id} className={`transfer ${t.state}`}>
              <span className="transfer-dir" title={t.upload ? "Hochladen" : "Herunterladen"}>
                {t.upload ? "↑" : "↓"}
              </span>
              <span className="transfer-name" title={`${t.path}\n${t.server}`}>
                {t.name}
              </span>
              <div className="meter" title={`${formatSize(t.done)} von ${formatSize(t.size)}`}>
                <div className="meter-fill" style={{ width: `${pct}%` }} />
              </div>
              <span className="transfer-state">
                {t.state === "running" ? `${Math.floor(pct)} %` : STATE_TEXT[t.state]}
                {t.error && <span className="error-text"> – {t.error}</span>}
              </span>
              <span className="transfer-buttons">
                {t.state === "failed" && (
                  <button className="small" onClick={() => api.transferRetry(t.id).catch(() => {})}>
                    {t.upload ? "Erneut" : "Fortsetzen"}
                  </button>
                )}
                <button className="small" onClick={() => api.transferCancel(t.id).catch(() => {})}>
                  {busy ? "Abbrechen" : "Entfernen"}
                </button>
              </span>
            </li>
          );
        })}
      </ul>
      {finished && (
        <button className="small clear-done" onClick={() => api.transfersClear().catch(() => {})}>
          Erledigte entfernen
        </button>
      )}
    </fieldset>
  );
}
