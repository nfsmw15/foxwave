// Favorites (bookmarks): quick connect menu and management dialog.
import { useEffect, useState, type DragEvent } from "react";
import { api, type IdentityView } from "./api";
import type { Bookmark, ChannelInfo, Settings } from "./api";
import { ContextMenu, type MenuItem } from "./ContextMenu";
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

const empty: Bookmark = { name: "", address: "", nickname: "", password: null, default_channel: null, folder: null };

type Selection = { kind: "bookmark"; index: number } | { kind: "folder"; name: string } | null;
/** What is being dragged. */
type Dragged = { kind: "bookmark"; index: number } | { kind: "folder"; name: string };

/** WebKitGTK (Linux) only starts a drag that carries data. */
const startDrag = (e: DragEvent<HTMLElement>) => {
  e.dataTransfer.setData("text/favorite", "1");
  e.dataTransfer.effectAllowed = "move";
};

/** Upper half of a row: before it; lower half: after it. */
const half = (e: DragEvent<HTMLElement>): "before" | "after" => {
  const r = e.currentTarget.getBoundingClientRect();
  return e.clientY - r.top < r.height / 2 ? "before" : "after";
};

export function FavoritesDialog(p: {
  settings: Settings;
  onSave: (s: Settings) => Promise<void>;
  onConnect: (b: Bookmark) => void;
  onClose: () => void;
}) {
  const [list, setList] = useState<Bookmark[]>(p.settings.bookmarks);
  // Folders in their order, including empty ones and folders only named by bookmarks.
  const [folders, setFolders] = useState<string[]>(() => {
    const named = p.settings.bookmarks.map((b) => b.folder?.trim()).filter((f): f is string => !!f);
    return [...new Set([...(p.settings.bookmark_folders ?? []), ...named])];
  });
  const [selection, setSelection] = useState<Selection>(list.length ? { kind: "bookmark", index: 0 } : null);
  const [dragged, setDragged] = useState<Dragged | null>(null);
  const [hint, setHint] = useState<{ key: string; where: "before" | "after" | "into" } | null>(null);
  /** Context menu of the favorite at `index`. */
  const [menu, setMenu] = useState<{ x: number; y: number; index: number } | null>(null);
  useEffect(() => {
    if (!menu) return;
    const close = () => setMenu(null);
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      // Only the menu closes, not the whole window.
      e.stopPropagation();
      e.preventDefault();
      close();
    };
    window.addEventListener("click", close);
    window.addEventListener("keydown", onKey, true);
    return () => {
      window.removeEventListener("click", close);
      window.removeEventListener("keydown", onKey, true);
    };
  }, [menu]);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const [identities, setIdentities] = useState<IdentityView[]>([]);
  useEffect(() => {
    api.listIdentities().then(setIdentities, () => {});
  }, []);

  const current = selection?.kind === "bookmark" ? list[selection.index] : null;
  const folderOf = (b: Bookmark) => b.folder?.trim() || null;

  const update = (patch: Partial<Bookmark>) => {
    if (selection?.kind !== "bookmark") return;
    setList(list.map((b, i) => (i === selection.index ? { ...b, ...patch } : b)));
  };
  const addBookmark = () => {
    const folder = selection?.kind === "folder" ? selection.name : current ? folderOf(current) : null;
    setList([...list, { ...empty, name: "Neuer Server", nickname: p.settings.nickname, folder }]);
    setSelection({ kind: "bookmark", index: list.length });
  };
  const addFolder = () => {
    let name = "Neuer Ordner";
    for (let n = 2; folders.includes(name); n++) name = `Neuer Ordner ${n}`;
    setFolders([...folders, name]);
    setSelection({ kind: "folder", name });
  };
  const renameFolder = (from: string, to: string) => {
    if (!to.trim() || folders.includes(to)) return;
    setFolders(folders.map((f) => (f === from ? to : f)));
    setList(list.map((b) => (folderOf(b) === from ? { ...b, folder: to } : b)));
    setSelection({ kind: "folder", name: to });
  };
  /** Deleting a folder keeps its favorites (they move to the top level). */
  const remove = () => {
    if (selection?.kind === "bookmark") {
      const next = list.filter((_, i) => i !== selection.index);
      setList(next);
      setSelection(next.length ? { kind: "bookmark", index: Math.min(selection.index, next.length - 1) } : null);
    } else if (selection?.kind === "folder") {
      setList(list.map((b) => (folderOf(b) === selection.name ? { ...b, folder: null } : b)));
      setFolders(folders.filter((f) => f !== selection.name));
      setSelection(null);
    }
  };

  /** Puts the dragged favorite next to `target` (or at the end of `folder`). */
  const dropBookmark = (folder: string | null, target: number | null, where: "before" | "after") => {
    if (dragged?.kind !== "bookmark") return;
    const moving = { ...list[dragged.index], folder };
    const rest = list.filter((_, i) => i !== dragged.index);
    let at = rest.length;
    if (target !== null) {
      const targetPos = rest.indexOf(list[target]);
      at = where === "before" ? targetPos : targetPos + 1;
    } else {
      // End of the folder: after its last favorite.
      const lastInFolder = rest.map((b) => folderOf(b)).lastIndexOf(folder);
      if (lastInFolder >= 0) at = lastInFolder + 1;
    }
    const next = [...rest.slice(0, at), moving, ...rest.slice(at)];
    setList(next);
    setSelection({ kind: "bookmark", index: at });
  };
  /** Entries to move the favorite at `index` into a folder or out of it. */
  const moveItems = (index: number): MenuItem[] => {
    const now = folderOf(list[index]);
    const move = (folder: string | null) => () => {
      if (folder === now) return;
      const rest = list.filter((_, i) => i !== index);
      setList([...rest, { ...list[index], folder }]);
      setSelection({ kind: "bookmark", index: rest.length });
    };
    if (!folders.length) return [{ label: "Noch keine Ordner vorhanden", disabled: true, action: () => {} }];
    return [
      { header: "In Ordner verschieben" },
      ...folders.map((f) => ({ label: f, checked: f === now, action: move(f) })),
      { separator: true },
      { label: "Ohne Ordner", checked: now === null, action: move(null) },
    ];
  };
  const dropFolder = (target: string, where: "before" | "after") => {
    if (dragged?.kind !== "folder" || dragged.name === target) return;
    const rest = folders.filter((f) => f !== dragged.name);
    const pos = rest.indexOf(target) + (where === "after" ? 1 : 0);
    setFolders([...rest.slice(0, pos), dragged.name, ...rest.slice(pos)]);
  };
  const endDrag = () => {
    setDragged(null);
    setHint(null);
  };

  const save = async () => {
    const cleaned = list.filter((b) => b.address.trim());
    await p.onSave({ ...p.settings, bookmarks: cleaned, bookmark_folders: folders });
    p.onClose();
  };

  const bookmarkRow = (b: Bookmark, i: number) => (
    <li key={`b${i}`}>
      <button
        draggable
        className={`fav-row${selection?.kind === "bookmark" && selection.index === i ? " selected" : ""}${
          hint?.key === `b${i}` ? ` drop-${hint.where}` : ""
        }`}
        onClick={() => setSelection({ kind: "bookmark", index: i })}
        onContextMenu={(e) => {
          e.preventDefault();
          setSelection({ kind: "bookmark", index: i });
          setMenu({ x: e.clientX, y: e.clientY, index: i });
        }}
        onDragStart={(e) => {
          startDrag(e);
          setDragged({ kind: "bookmark", index: i });
        }}
        onDragEnd={endDrag}
        onDragOver={(e) => {
          if (dragged?.kind !== "bookmark" || dragged.index === i) return;
          e.preventDefault();
          setHint({ key: `b${i}`, where: half(e) });
        }}
        onDrop={(e) => {
          e.preventDefault();
          dropBookmark(folderOf(b), i, half(e));
          endDrag();
        }}
      >
        {b.name || b.address || "(ohne Namen)"}
      </button>
    </li>
  );

  const topLevel = list.map((b, i) => ({ b, i })).filter(({ b }) => folderOf(b) === null);

  return (
    <Modal title="Favoriten verwalten" onClose={p.onClose} wide>
      <div className="groups favorites">
        <div className="fav-side">
          <ul className="group-list fav-list">
            {topLevel.map(({ b, i }) => bookmarkRow(b, i))}
            {folders.map((f) => (
              <li key={`f${f}`}>
                <button
                  draggable
                  className={`fav-row folder-title${selection?.kind === "folder" && selection.name === f ? " selected" : ""}${
                    hint?.key === `f${f}` ? ` drop-${hint.where}` : ""
                  }`}
                  onClick={() => setSelection({ kind: "folder", name: f })}
                  onDoubleClick={() => {
                    const next = new Set(collapsed);
                    if (next.has(f)) next.delete(f);
                    else next.add(f);
                    setCollapsed(next);
                  }}
                  onDragStart={(e) => {
                    startDrag(e);
                    setDragged({ kind: "folder", name: f });
                  }}
                  onDragEnd={endDrag}
                  onDragOver={(e) => {
                    if (!dragged) return;
                    e.preventDefault();
                    setHint({ key: `f${f}`, where: dragged.kind === "bookmark" ? "into" : half(e) });
                  }}
                  onDrop={(e) => {
                    e.preventDefault();
                    if (dragged?.kind === "bookmark") dropBookmark(f, null, "after");
                    else dropFolder(f, half(e));
                    endDrag();
                  }}
                >
                  {collapsed.has(f) ? "▸" : "▾"} 📁 {f}
                </button>
                {!collapsed.has(f) && (
                  <ul className="folder-items">
                    {list.map((b, i) => ({ b, i })).filter(({ b }) => folderOf(b) === f).map(({ b, i }) => bookmarkRow(b, i))}
                  </ul>
                )}
              </li>
            ))}
          </ul>
          <div
            className={`fav-toplevel-drop${hint?.key === "top" ? " drop-into" : ""}`}
            onDragOver={(e) => {
              if (dragged?.kind !== "bookmark") return;
              e.preventDefault();
              setHint({ key: "top", where: "into" });
            }}
            onDragLeave={() => setHint((h) => (h?.key === "top" ? null : h))}
            onDrop={(e) => {
              e.preventDefault();
              dropBookmark(null, null, "after");
              endDrag();
            }}
          >
            Hierher ziehen: ohne Ordner
          </div>
          <div className="member-buttons">
            <button className="small" onClick={addBookmark} title="Favorit hinzufügen">
              + Favorit
            </button>
            <button className="small" onClick={addFolder} title="Ordner anlegen">
              + Ordner
            </button>
            <button className="small" onClick={remove} disabled={!selection} title="Ausgewählten entfernen">
              −
            </button>
          </div>
          <p className="hint">Zum Sortieren oder in einen Ordner ziehen (oder Rechtsklick). Doppelklick auf einen Ordner klappt ihn zu.</p>
        </div>
        {selection?.kind === "folder" ? (
          <div className="group-editor">
            <label>
              Ordnername
              <input
                key={selection.name}
                defaultValue={selection.name}
                maxLength={48}
                onBlur={(e) => renameFolder(selection.name, e.target.value.trim())}
                onKeyDown={(e) => e.key === "Enter" && renameFolder(selection.name, e.currentTarget.value.trim())}
              />
            </label>
            <p className="hint">
              Favoriten kommen in den Ordner, indem du sie links darauf ziehst oder per Rechtsklick auf den Favoriten verschiebst.
            </p>
            <p className="hint">Beim Entfernen eines Ordners bleiben seine Favoriten erhalten.</p>
          </div>
        ) : current ? (
          <div className="group-editor">
            <label>
              Name
              <input value={current.name} maxLength={64} onChange={(e) => update({ name: e.target.value })} />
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
                <input value={current.nickname} maxLength={32} onChange={(e) => update({ nickname: e.target.value })} />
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
              Identität (wer du auf diesem Server bist)
              <select value={current.identity ?? ""} onChange={(e) => update({ identity: e.target.value || null })}>
                <option value="">Standard ({identities.find((i) => i.is_default)?.name ?? "…"})</option>
                {identities.map((i) => (
                  <option key={i.id} value={i.id}>
                    {i.name}
                  </option>
                ))}
              </select>
            </label>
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
            <div className="group-actions">
              <button
                onClick={async () => {
                  await p.onSave({
                    ...p.settings,
                    bookmarks: list.filter((b) => b.address.trim()),
                    bookmark_folders: folders,
                  });
                  p.onConnect(current);
                }}
                disabled={!current.address.trim() || !current.nickname.trim()}
              >
                Verbinden
              </button>
            </div>
          </div>
        ) : (
          <p className="hint">Noch keine Favoriten. Mit „+ Favorit“ hinzufügen.</p>
        )}
      </div>
      {menu && <ContextMenu x={menu.x} y={menu.y} items={moveItems(menu.index)} onClose={() => setMenu(null)} />}
      <div className="actions">
        <span className="grow" />
        <button onClick={p.onClose}>Abbrechen</button>
        <button className="primary" onClick={save}>
          Speichern
        </button>
      </div>
    </Modal>
  );
}
