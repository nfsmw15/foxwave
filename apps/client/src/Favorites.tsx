// Favorites (bookmarks): quick connect menu and management dialog.
import { useState } from "react";
import { bookmarkFolders, type Bookmark, type ChannelInfo, type Settings } from "./api";
import { Modal } from "./Dialogs";

/** "Parent/Child" path of a channel, used to find it again on every server start. */
export function channelPath(channels: ChannelInfo[], id: number): string {
  const byId = new Map(channels.map((c) => [c.id, c]));
  const parts: string[] = [];
  let current = byId.get(id);
  for (let guard = 0; current && guard < 16; guard++) {
    parts.unshift(current.name);
    current = current.parent === null ? undefined : byId.get(current.parent);
  }
  return parts.join("/");
}

export function findChannelByPath(channels: ChannelInfo[], path: string): ChannelInfo | undefined {
  return channels.find((c) => channelPath(channels, c.id).toLowerCase() === path.toLowerCase());
}

const empty: Bookmark = { name: "", address: "", nickname: "", password: null, default_channel: null };

export function FavoritesDialog(p: {
  settings: Settings;
  onSave: (s: Settings) => Promise<void>;
  onConnect: (b: Bookmark) => void;
  onClose: () => void;
}) {
  const [list, setList] = useState<Bookmark[]>(p.settings.bookmarks);
  const [index, setIndex] = useState<number | null>(list.length ? 0 : null);
  const current = index === null ? null : list[index];

  const update = (patch: Partial<Bookmark>) => {
    if (index === null) return;
    setList(list.map((b, i) => (i === index ? { ...b, ...patch } : b)));
  };
  const add = () => {
    setList([...list, { ...empty, name: "Neuer Server", nickname: p.settings.nickname }]);
    setIndex(list.length);
  };
  const remove = () => {
    if (index === null) return;
    const next = list.filter((_, i) => i !== index);
    setList(next);
    setIndex(next.length ? Math.min(index, next.length - 1) : null);
  };
  const groups = bookmarkFolders(list);
  const folders = groups.map((g) => g.folder).filter((f): f is string => f !== null);
  /** Moves within the folder (the order shown). */
  const move = (delta: number) => {
    if (index === null) return;
    const group = groups.find((g) => g.items.some((x) => x.i === index));
    if (!group) return;
    const pos = group.items.findIndex((x) => x.i === index);
    const other = group.items[pos + delta];
    if (!other) return;
    const next = [...list];
    [next[index], next[other.i]] = [next[other.i], next[index]];
    setList(next);
    setIndex(other.i);
  };
  const currentGroup = groups.find((g) => g.items.some((x) => x.i === index));
  const posInGroup = currentGroup ? currentGroup.items.findIndex((x) => x.i === index) : -1;
  const save = async () => {
    const cleaned = list.filter((b) => b.address.trim());
    await p.onSave({ ...p.settings, bookmarks: cleaned });
    p.onClose();
  };

  return (
    <Modal title="Favoriten verwalten" onClose={p.onClose} wide>
      <div className="groups">
        <div>
          <ul className="group-list">
            {groups.map((g) => (
              <li key={g.folder ?? ""}>
                {g.folder !== null && <div className="folder-title">📁 {g.folder}</div>}
                <ul className={g.folder !== null ? "folder-items" : undefined}>
                  {g.items.map(({ b, i }) => (
                    <li key={i}>
                      <button className={i === index ? "selected" : undefined} onClick={() => setIndex(i)}>
                        {b.name || b.address || "(ohne Namen)"}
                      </button>
                    </li>
                  ))}
                </ul>
              </li>
            ))}
          </ul>
          <div className="actions" style={{ justifyContent: "flex-start" }}>
            <button className="small" onClick={add} title="Hinzufügen">
              +
            </button>
            <button className="small" onClick={remove} disabled={index === null} title="Entfernen">
              −
            </button>
            <button className="small" onClick={() => move(-1)} disabled={posInGroup <= 0} title="Nach oben">
              ↑
            </button>
            <button
              className="small"
              onClick={() => move(1)}
              disabled={!currentGroup || posInGroup >= currentGroup.items.length - 1}
              title="Nach unten"
            >
              ↓
            </button>
          </div>
        </div>
        {current ? (
          <div className="group-editor">
            <label>
              Name
              <input value={current.name} maxLength={64} onChange={(e) => update({ name: e.target.value })} />
            </label>
            <label>
              Ordner (leer = ohne Ordner)
              <input
                value={current.folder ?? ""}
                maxLength={48}
                list="favorite-folders"
                placeholder="z. B. Clan oder Freunde"
                onChange={(e) => update({ folder: e.target.value || null })}
              />
              <datalist id="favorite-folders">
                {folders.map((f) => (
                  <option key={f} value={f} />
                ))}
              </datalist>
            </label>
            <label>
              Serveradresse
              <input
                value={current.address}
                placeholder="host oder host:7744"
                onChange={(e) => update({ address: e.target.value })}
              />
            </label>
            <div className="grid">
              <label>
                Nickname
                <input
                  value={current.nickname}
                  maxLength={32}
                  onChange={(e) => update({ nickname: e.target.value })}
                />
              </label>
              <label>
                Server-Passwort (falls nötig)
                <input
                  type="password"
                  value={current.password ?? ""}
                  maxLength={128}
                  onChange={(e) => update({ password: e.target.value || null })}
                />
              </label>
            </div>
            <label>
              Standardkanal (nach dem Verbinden betreten)
              <input
                value={current.default_channel ?? ""}
                placeholder="z. B. Gaming/CS – leer = Standardkanal des Servers"
                onChange={(e) => update({ default_channel: e.target.value || null })}
              />
            </label>
            <p className="hint">
              Tipp: Während du verbunden bist, kannst du per Rechtsklick auf einen Kanal „Als meinen Standardkanal
              setzen“ wählen.
            </p>
            <div className="actions">
              <button
                onClick={async () => {
                  await p.onSave({ ...p.settings, bookmarks: list.filter((b) => b.address.trim()) });
                  p.onConnect(current);
                }}
                disabled={!current.address.trim() || !current.nickname.trim()}
              >
                Verbinden
              </button>
            </div>
          </div>
        ) : (
          <p className="hint">Noch keine Favoriten. Mit „+“ hinzufügen.</p>
        )}
      </div>
      <div className="actions">
        <button onClick={p.onClose}>Abbrechen</button>
        <button className="primary" onClick={save}>
          Speichern
        </button>
      </div>
    </Modal>
  );
}
