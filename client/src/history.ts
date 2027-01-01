// Chat history across restarts, stored per server in the webview's local storage.
import type { ChatEvent } from "./api";

const MAX_LINES = 200;

export type StoredLine = ChatEvent & { old?: boolean };

/** `scope` is "server", "channel:<id>" or "pm:<uid>". */
function storageKey(address: string, scope: string) {
  return `chat:${address.toLowerCase()}:${scope}`;
}

export function loadHistory(address: string, scope: string): StoredLine[] {
  try {
    const raw = localStorage.getItem(storageKey(address, scope));
    const lines: StoredLine[] = raw ? JSON.parse(raw) : [];
    return Array.isArray(lines) ? lines.map((l) => ({ ...l, old: true })) : [];
  } catch {
    return [];
  }
}

export function appendHistory(address: string, scope: string, line: ChatEvent) {
  try {
    const key = storageKey(address, scope);
    const raw = localStorage.getItem(key);
    const lines: ChatEvent[] = raw ? JSON.parse(raw) : [];
    lines.push(line);
    localStorage.setItem(key, JSON.stringify(lines.slice(-MAX_LINES)));
  } catch {
    // Storage full or unavailable: history is a convenience only.
  }
}

/** Changes or (with `null` from `change`) drops the stored line with this id. */
export function updateHistory(address: string, scope: string, id: number, change: (l: ChatEvent) => ChatEvent | null) {
  try {
    const key = storageKey(address, scope);
    const raw = localStorage.getItem(key);
    if (!raw) return;
    const lines: ChatEvent[] = JSON.parse(raw);
    const next = lines.flatMap((l) => {
      if (l.id !== id) return [l];
      const c = change(l);
      return c ? [c] : [];
    });
    localStorage.setItem(key, JSON.stringify(next));
  } catch {
    // Storage full or unavailable: history is a convenience only.
  }
}
