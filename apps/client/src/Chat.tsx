import { useEffect, useRef, useState, type ReactNode } from "react";
import { api, errorText, type ChatEvent, type ClientInfo, type Snapshot, type TextTarget } from "./api";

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

export function Chat(p: Props) {
  const [draft, setDraft] = useState("");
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
      return p.snap.channels.find((c) => c.id === me?.channel)?.name ?? "Kanal";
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

  const peerOffline = p.tab.startsWith("pm:") && !p.clientsById.has(Number(p.tab.slice(3)));

  return (
    <div className="chat">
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
        {lines.map((l, i) => (
          <div
            key={i}
            className={`line${l.system ? " system" : ""}${l.old ? " old" : ""}${
              !l.system && l.from !== p.snap.my_id && mentions(l.text, myNickname) ? " mention" : ""
            }`}
          >
            <span className="time">{time(l.time_ms)}</span>
            {!l.system && <span className={l.from === p.snap.my_id ? "author me" : "author"}>{l.from_name}:</span>}
            <span className="text">{l.system ? l.text : renderText(l.text, nicknames)}</span>
          </div>
        ))}
      </div>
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
          }}
        />
        <button onClick={send} disabled={!draft.trim() || !p.snap.connected}>
          Senden
        </button>
      </div>
    </div>
  );
}
