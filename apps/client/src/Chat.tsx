import { useEffect, useRef, useState, type ReactNode } from "react";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import {
  api,
  channelLabel,
  errorText,
  permsIn,
  MAX_INLINE_IMAGE,
  MAX_SHARED_FILE,
  PAGE_HANDLES_DROPS,
  type Attachment,
  type ChatEvent,
  type ClientInfo,
  type Snapshot,
  type TextTarget,
  type UploadProgress,
} from "./api";
import { AvatarView, StatusIcon } from "./icons";

/** `old`: from the history (shown dimmed). */
export type ChatLine = ChatEvent & { old?: boolean };

/** Tab key for a message: "server", "channel" or "pm:<peer id>". */
export function chatKey(target: TextTarget, from: number, myId: number): string {
  if (target === "Server") return "server";
  if (target === "Channel") return "channel";
  return `pm:${from === myId ? target.Client : from}`;
}

function targetOf(key: string): TextTarget {
  if (key === "server") return "Server";
  if (key === "channel") return "Channel";
  return { Client: Number(key.slice(3)) };
}

interface Props {
  snap: Snapshot;
  chats: Record<string, ChatLine[]>;
  unread: Record<string, number>;
  tab: string;
  onTab: (key: string) => void;
  onClose: (key: string) => void;
  clientsById: Map<number, ClientInfo>;
  onError: (e: string) => void;
  /** Tabs with an unread message that mentions us. */
  mentioned: Set<string>;
  /** Loaded images by file id; `null` if one couldn't be shown. */
  images: Record<string, string | null>;
  upload: UploadProgress | null;
}

export function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(0)} KB`;
  if (bytes < 1024 ** 3) return `${(bytes / (1024 * 1024)).toFixed(1).replace(".", ",")} MB`;
  if (bytes < 1024 ** 4) return `${(bytes / 1024 ** 3).toFixed(1).replace(".", ",")} GB`;
  return `${(bytes / 1024 ** 4).toFixed(1).replace(".", ",")} TB`;
}

function save(a: Attachment, onError: (e: string) => void) {
  api.saveAttachment(a.id, a.name).catch((e) => onError(errorText(e)));
}

function FileCard({ a, onError, note }: { a: Attachment; onError: (e: string) => void; note?: string }) {
  return (
    <div className="file-card">
      <StatusIcon name="file" title="Datei" size={20} />
      <div className="file-info">
        <span className="file-name" title={a.name}>
          {a.name}
        </span>
        <span className="hint">{note ?? formatSize(a.size)}</span>
      </div>
      <button className="small" onClick={() => save(a, onError)}>
        Speichern …
      </button>
    </div>
  );
}

/** Images show inline (loaded on demand); everything else is a card to save. */
function AttachmentView(p: {
  a: Attachment;
  url: string | null | undefined;
  onOpen: (a: Attachment, url: string) => void;
  onError: (e: string) => void;
}) {
  const inline = p.a.image && p.a.size <= MAX_INLINE_IMAGE;
  useEffect(() => {
    if (inline && p.url === undefined) api.fetchImage(p.a.id).catch(() => {});
  }, [inline, p.a.id, p.url]);
  if (!inline) return <FileCard a={p.a} onError={p.onError} />;
  if (p.url === null) return <FileCard a={p.a} onError={p.onError} note="Bild nicht verfügbar" />;
  if (p.url === undefined) return <div className="image-placeholder">Bild wird geladen …</div>;
  const url = p.url;
  return (
    <button className="image-button" title={p.a.name} onClick={() => p.onOpen(p.a, url)}>
      <img className="chat-image" src={url} alt={p.a.name} />
    </button>
  );
}

const time = (ms: number) => new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });

const URL_PATTERN = /https?:\/\/[^\s<>"']+/gi;

/** Same rule as `mentions` in the Rust client: "@name" not followed by more of a word. */
export function mentions(text: string, nickname: string): boolean {
  if (!nickname) return false;
  const lower = text.toLowerCase();
  const needle = "@" + nickname.toLowerCase();
  let from = 0;
  for (;;) {
    const pos = lower.indexOf(needle, from);
    if (pos < 0) return false;
    const next = lower.charAt(pos + needle.length);
    if (!next || !/[\p{L}\p{N}_]/u.test(next)) return true;
    from = pos + needle.length;
  }
}

/** Highlights "@name" for known nicknames (longest first, so "@Max M" beats "@Max"). */
function highlightMentions(text: string, nicknames: string[], keyBase: number): ReactNode[] {
  const sorted = [...nicknames].filter(Boolean).sort((a, b) => b.length - a.length);
  const out: ReactNode[] = [];
  let buffer = "";
  for (let i = 0; i < text.length; ) {
    if (text[i] === "@") {
      const rest = text.slice(i + 1).toLowerCase();
      const name = sorted.find((n) => {
        if (!rest.startsWith(n.toLowerCase())) return false;
        const next = rest.charAt(n.length);
        return !next || !/[\p{L}\p{N}_]/u.test(next);
      });
      if (name) {
        if (buffer) out.push(buffer);
        buffer = "";
        out.push(
          <span key={`${keyBase}-${i}`} className="mention-tag">
            {text.slice(i, i + 1 + name.length)}
          </span>,
        );
        i += 1 + name.length;
        continue;
      }
    }
    buffer += text[i];
    i += 1;
  }
  if (buffer) out.push(buffer);
  return out;
}

/** Plain text with web links made clickable (opened in the system browser) and mentions highlighted. */
function renderText(text: string, nicknames: string[]) {
  const parts: ReactNode[] = [];
  let last = 0;
  for (const m of text.matchAll(URL_PATTERN)) {
    // Trailing punctuation usually ends the sentence, not the link.
    const url = m[0].replace(/[.,;:!?)\]]+$/, "");
    const start = m.index ?? 0;
    parts.push(...highlightMentions(text.slice(last, start), nicknames, last));
    parts.push(
      <a key={`u${start}`} title={url} onClick={() => api.openLink(url).catch(() => {})}>
        {url}
      </a>,
    );
    last = start + url.length;
  }
  parts.push(...highlightMentions(text.slice(last), nicknames, last));
  return parts;
}

/** Changing or deleting a message right in its line. */
type LineAction = { kind: "edit"; id: number; text: string } | { kind: "confirm"; id: number };

export function Chat(p: Props) {
  const [draft, setDraft] = useState("");
  const [action, setAction] = useState<LineAction | null>(null);
  const [viewer, setViewer] = useState<{ a: Attachment; url: string } | null>(null);
  const [dragging, setDragging] = useState(false);
  const [suggestIndex, setSuggestIndex] = useState(0);
  const [caret, setCaret] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const lines = p.chats[p.tab] ?? [];
  const myNickname = p.clientsById.get(p.snap.my_id)?.nickname ?? "";
  const nicknames = [...p.clientsById.values()].map((c) => c.nickname);

  // "@…" right before the caret opens the suggestion list.
  const at = draft.lastIndexOf("@", caret - 1);
  const query = at >= 0 && (at === 0 || /\s/.test(draft[at - 1])) ? draft.slice(at + 1, caret) : null;
  const suggestions =
    query !== null && !query.includes("\n")
      ? nicknames
          .filter((n) => n !== myNickname && n.toLowerCase().startsWith(query.toLowerCase()))
          .sort((a, b) => a.localeCompare(b))
          .slice(0, 6)
      : [];
  const accept = (name: string) => {
    const next = draft.slice(0, at) + "@" + name + " " + draft.slice(caret);
    const pos = at + name.length + 2;
    setDraft(next);
    setCaret(pos);
    setSuggestIndex(0);
    requestAnimationFrame(() => inputRef.current?.setSelectionRange(pos, pos));
  };

  useEffect(() => {
    listRef.current?.scrollTo({ top: listRef.current.scrollHeight });
  }, [lines.length, p.tab]);

  const pmKeys = Object.keys(p.chats).filter((k) => k.startsWith("pm:"));
  if (p.tab.startsWith("pm:") && !pmKeys.includes(p.tab)) pmKeys.push(p.tab);

  const tabName = (key: string) => {
    if (key === "server") return "Server";
    if (key === "channel") {
      const me = p.clientsById.get(p.snap.my_id);
      const name = p.snap.channels.find((c) => c.id === me?.channel)?.name;
      return name ? channelLabel(name) : "Kanal";
    }
    const peer = p.clientsById.get(Number(key.slice(3)));
    return peer ? peer.nickname : "(offline)";
  };

  const send = () => {
    const text = draft.trim();
    if (!text) return;
    api
      .send({ SendText: { target: targetOf(p.tab), text } })
      .then(() => setDraft(""))
      .catch((e) => p.onError(errorText(e)));
  };

  // Others' messages may go with the right for this chat (never private ones).
  const myChannel = p.clientsById.get(p.snap.my_id)?.channel;
  const canModerate =
    p.snap.connected &&
    (p.tab === "server"
      ? p.snap.perms.delete_messages
      : p.tab === "channel" && myChannel !== undefined && permsIn(p.snap, myChannel).delete_messages);
  const remove = (id: number) => {
    setAction(null);
    api.send({ DeleteMessage: { id } }).catch((e) => p.onError(errorText(e)));
  };
  const saveEdit = (id: number, text: string, before: string) => {
    setAction(null);
    const t = text.trim();
    if (!t || t === before) return;
    api.send({ EditMessage: { id, text: t } }).catch((e) => p.onError(errorText(e)));
  };
  /** Up arrow in an empty input edits one's last message (as in Discord). */
  const editLast = () => {
    const last = [...lines].reverse().find((l) => !l.system && l.id && l.from === p.snap.my_id);
    if (last && !last.attachment && !last.removed_by) setAction({ kind: "edit", id: last.id, text: last.text });
  };

  const peerOffline = p.tab.startsWith("pm:") && !p.clientsById.has(Number(p.tab.slice(3)));
  const canShare = p.snap.connected && p.snap.perms.upload_files && p.snap.perms.send_text && !peerOffline;
  const share = (path: string | null) =>
    api.shareFile(targetOf(p.tab), path).catch((e) => p.onError(errorText(e)));

  // Files dropped onto the window go to the open chat tab.
  const shareDropped = (file: File) => {
    if (file.size > MAX_SHARED_FILE) return p.onError("Die Datei ist zu groß für den Chat");
    // Dropped folders can't be read either.
    api.shareDropped(targetOf(p.tab), file).catch((e) => p.onError(errorText(e)));
  };
  const shareRef = useRef({ canShare, share, shareDropped });
  shareRef.current = { canShare, share, shareDropped };
  useEffect(() => {
    if (!PAGE_HANDLES_DROPS) return;
    const isFile = (e: DragEvent) => !!e.dataTransfer?.types.includes("Files");
    const over = (e: DragEvent) => isFile(e) && setDragging(shareRef.current.canShare);
    // Leaving the window, not just moving on to another element.
    const leave = (e: DragEvent) => e.relatedTarget === null && setDragging(false);
    const drop = (e: DragEvent) => {
      setDragging(false);
      const files = e.dataTransfer?.files;
      if (!isFile(e) || !files?.length || !shareRef.current.canShare) return;
      if (files.length > 1) p.onError("Bitte nur eine Datei auf einmal");
      shareRef.current.shareDropped(files[0]);
    };
    window.addEventListener("dragover", over);
    window.addEventListener("dragleave", leave);
    window.addEventListener("drop", drop);
    return () => {
      window.removeEventListener("dragover", over);
      window.removeEventListener("dragleave", leave);
      window.removeEventListener("drop", drop);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  useEffect(() => {
    if (PAGE_HANDLES_DROPS) return;
    let off: (() => void) | undefined;
    let cancelled = false;
    getCurrentWebview()
      .onDragDropEvent((e) => {
        const t = e.payload.type;
        if (t === "enter" || t === "over") setDragging(shareRef.current.canShare);
        else setDragging(false);
        if (t === "drop" && shareRef.current.canShare && e.payload.paths.length > 0) {
          if (e.payload.paths.length > 1) p.onError("Bitte nur eine Datei auf einmal");
          shareRef.current.share(e.payload.paths[0]);
        }
      })
      .then((u) => (cancelled ? u() : (off = u)))
      .catch(() => {});
    return () => {
      cancelled = true;
      off?.();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  return (
    <div className={dragging ? "chat dragging" : "chat"}>
      <div className="tabs">
        {["server", "channel", ...pmKeys].map((key) => (
          <button key={key} className={key === p.tab ? "tab active" : "tab"} onClick={() => p.onTab(key)}>
            {tabName(key)}
            {(p.unread[key] ?? 0) > 0 && (
              <span className={p.mentioned.has(key) ? "unread mention" : "unread"}>
                {p.mentioned.has(key) ? "@ " : ""}
                {p.unread[key]}
              </span>
            )}
            {key.startsWith("pm:") && (
              <span
                className="close"
                onClick={(e) => {
                  e.stopPropagation();
                  p.onClose(key);
                }}
              >
                ×
              </span>
            )}
          </button>
        ))}
      </div>
      <div className="lines" ref={listRef}>
        {lines.map((l, i) => {
          const own = !l.system && l.from === p.snap.my_id;
          const live = !l.system && !!l.id && p.snap.connected;
          const canEdit = live && own && !l.attachment && !l.removed_by;
          const canDelete = live && (own || (canModerate && !l.removed_by));
          const editing = action?.kind === "edit" && action.id === l.id && live ? action : null;
          const confirming = action?.kind === "confirm" && action.id === l.id && live;
          return (
            <div
              key={l.id ? `m${l.id}` : `i${i}`}
              className={`line${l.system ? " system" : ""}${l.old ? " old" : ""}${
                !l.system && l.from !== p.snap.my_id && mentions(l.text, myNickname) ? " mention" : ""
              }`}
            >
              <span className="time">{time(l.time_ms)}</span>
              {!l.system && (
                <span className="chat-avatar">
                  <AvatarView id={p.clientsById.get(l.from)?.avatar ?? null} name={l.from_name} size={18} />
                </span>
              )}
              {!l.system && <span className={own ? "author me" : "author"}>{l.from_name}:</span>}
              {editing ? (
                <input
                  className="edit-line"
                  autoFocus
                  maxLength={4096}
                  value={editing.text}
                  onChange={(e) => setAction({ ...editing, text: e.target.value })}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") saveEdit(l.id, editing.text, l.text);
                    if (e.key === "Escape") setAction(null);
                  }}
                  onBlur={() => setAction(null)}
                  title="Enter speichert, Esc bricht ab"
                />
              ) : l.removed_by ? (
                <span className="text removed">Nachricht von {l.removed_by} entfernt</span>
              ) : (
                <span className="text">
                  {l.system ? l.text : renderText(l.text, nicknames)}
                  {l.edited && <span className="edited"> (bearbeitet)</span>}
                  {l.attachment && (
                    <AttachmentView
                      a={l.attachment}
                      url={p.images[l.attachment.id]}
                      onOpen={(a, url) => setViewer({ a, url })}
                      onError={p.onError}
                    />
                  )}
                </span>
              )}
              {confirming ? (
                <span className="line-confirm">
                  {own ? "Löschen?" : "Für alle entfernen?"}
                  <button className="small danger" autoFocus onClick={() => remove(l.id)}>
                    Ja
                  </button>
                  <button className="small" onClick={() => setAction(null)}>
                    Nein
                  </button>
                </span>
              ) : (
                !editing &&
                (canEdit || canDelete) && (
                  <span className="line-actions">
                    {canEdit && (
                      <button title="Bearbeiten" onClick={() => setAction({ kind: "edit", id: l.id, text: l.text })}>
                        <StatusIcon name="edit" title="Bearbeiten" size={13} />
                      </button>
                    )}
                    {canDelete && (
                      <button
                        title={own ? "Löschen (Umschalt: ohne Rückfrage)" : "Entfernen (Umschalt: ohne Rückfrage)"}
                        onClick={(e) => (e.shiftKey ? remove(l.id) : setAction({ kind: "confirm", id: l.id }))}
                      >
                        <StatusIcon name="trash" title="Löschen" size={13} />
                      </button>
                    )}
                  </span>
                )
              )}
            </div>
          );
        })}
      </div>
      {p.upload && !p.upload.done && (
        <div className="upload-progress" title={p.upload.name}>
          <span>Sende {p.upload.name} …</span>
          <div className="meter">
            <div className="meter-fill" style={{ width: `${(100 * p.upload.sent) / p.upload.size}%` }} />
          </div>
        </div>
      )}
      {viewer && (
        <div className="backdrop" onMouseDown={(e) => e.target === e.currentTarget && setViewer(null)}>
          <div className="image-viewer" onKeyDown={(e) => e.key === "Escape" && setViewer(null)}>
            <img src={viewer.url} alt={viewer.a.name} onClick={() => setViewer(null)} />
            <div className="actions">
              <span className="file-name">{viewer.a.name}</span>
              <span className="grow" />
              <button onClick={() => save(viewer.a, p.onError)}>Speichern …</button>
              <button className="primary" autoFocus onClick={() => setViewer(null)}>
                Schließen
              </button>
            </div>
          </div>
        </div>
      )}
      <div className="composer">
        {suggestions.length > 0 && (
          <ul className="suggestions">
            {suggestions.map((n, i) => (
              <li key={n}>
                <button
                  className={i === suggestIndex % suggestions.length ? "active" : undefined}
                  onMouseDown={(e) => {
                    e.preventDefault();
                    accept(n);
                  }}
                >
                  @{n}
                </button>
              </li>
            ))}
          </ul>
        )}
        {p.snap.perms.upload_files && (
          <button
            className="attach"
            title="Bild oder Datei teilen (oder ins Fenster ziehen)"
            disabled={!canShare}
            onClick={() => share(null)}
          >
            <StatusIcon name="clip" title="Datei teilen" size={16} />
          </button>
        )}
        <input
          ref={inputRef}
          value={draft}
          maxLength={4096}
          disabled={!p.snap.connected || !p.snap.perms.send_text || peerOffline}
          placeholder={
            !p.snap.connected
              ? "Nicht verbunden"
              : peerOffline
                ? "Gesprächspartner ist offline"
                : `Nachricht an ${tabName(p.tab)}`
          }
          onChange={(e) => {
            setDraft(e.target.value);
            setCaret(e.target.selectionStart ?? e.target.value.length);
            setSuggestIndex(0);
          }}
          onSelect={(e) => setCaret(e.currentTarget.selectionStart ?? 0)}
          onKeyDown={(e) => {
            if (suggestions.length > 0) {
              if (e.key === "ArrowDown" || e.key === "ArrowUp") {
                e.preventDefault();
                setSuggestIndex((i) => i + (e.key === "ArrowDown" ? 1 : suggestions.length - 1));
                return;
              }
              if (e.key === "Tab" || e.key === "Enter") {
                e.preventDefault();
                accept(suggestions[suggestIndex % suggestions.length]);
                return;
              }
              if (e.key === "Escape") {
                setCaret(-1);
                return;
              }
            }
            if (e.key === "Enter") send();
            if (e.key === "ArrowUp" && !draft) {
              e.preventDefault();
              editLast();
            }
          }}
        />
        <button onClick={send} disabled={!draft.trim() || !p.snap.connected}>
          Senden
        </button>
      </div>
    </div>
  );
}
