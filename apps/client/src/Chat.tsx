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
}

const time = (ms: number) => new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });

const URL_PATTERN = /https?:\/\/[^\s<>"']+/gi;

/** Plain text with web links made clickable; they open in the system browser. */
function linkify(text: string) {
  const parts: ReactNode[] = [];
  let last = 0;
  for (const m of text.matchAll(URL_PATTERN)) {
    // Trailing punctuation usually ends the sentence, not the link.
    const url = m[0].replace(/[.,;:!?)\]]+$/, "");
    const start = m.index ?? 0;
    parts.push(text.slice(last, start));
    parts.push(
      <a key={start} title={url} onClick={() => api.openLink(url).catch(() => {})}>
        {url}
      </a>,
    );
    last = start + url.length;
  }
  parts.push(text.slice(last));
  return parts;
}

export function Chat(p: Props) {
  const [draft, setDraft] = useState("");
  const listRef = useRef<HTMLDivElement>(null);
  const lines = p.chats[p.tab] ?? [];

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
            {(p.unread[key] ?? 0) > 0 && <span className="unread">{p.unread[key]}</span>}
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
          <div key={i} className={`line${l.system ? " system" : ""}${l.old ? " old" : ""}`}>
            <span className="time">{time(l.time_ms)}</span>
            {!l.system && <span className={l.from === p.snap.my_id ? "author me" : "author"}>{l.from_name}:</span>}
            <span className="text">{l.system ? l.text : linkify(l.text)}</span>
          </div>
        ))}
      </div>
      <div className="composer">
        <input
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
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={(e) => e.key === "Enter" && send()}
        />
        <button onClick={send} disabled={!draft.trim() || !p.snap.connected}>
          Senden
        </button>
      </div>
    </div>
  );
}
