// Built-in icon set, custom icon loading and the icon picker.
import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { api, errorText, type Icon } from "./api";

/** 24×24 stroke paths; names match `BUILTIN_ICONS` on the server. */
const PATHS: Record<string, string> = {
  chat: "M21 12a8 8 0 0 1-11.6 7.1L4 20l1-4.6A8 8 0 1 1 21 12z",
  game: "M6 9h12a4 4 0 0 1 4 4v1a3 3 0 0 1-5.2 2l-1.3-1.5H8.5L7.2 16A3 3 0 0 1 2 14v-1a4 4 0 0 1 4-4z M7 11.5v3 M5.5 13h3 M16 12.5h.01 M18 14h.01",
  music: "M9 18V5l12-2v13 M9 18a3 3 0 1 1-6 0 3 3 0 0 1 6 0z M21 16a3 3 0 1 1-6 0 3 3 0 0 1 6 0z",
  headset: "M3 18v-6a9 9 0 0 1 18 0v6 M21 19a2 2 0 0 1-2 2h-1v-6h3z M3 19a2 2 0 0 0 2 2h1v-6H3z",
  mic: "M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3z M19 10v2a7 7 0 0 1-14 0v-2 M12 19v3 M8 22h8",
  afk: "M21 12.8A9 9 0 1 1 11.2 3a7 7 0 0 0 9.8 9.8z",
  coffee: "M17 8h1a4 4 0 0 1 0 8h-1 M3 8h14v9a4 4 0 0 1-4 4H7a4 4 0 0 1-4-4z M6 2v3 M10 2v3 M14 2v3",
  star: "M12 2l3.1 6.3 6.9 1-5 4.9 1.2 6.8L12 17.8 5.8 21l1.2-6.8-5-4.9 6.9-1z",
  heart: "M20.8 4.6a5.5 5.5 0 0 0-7.8 0L12 5.7l-1-1.1a5.5 5.5 0 0 0-7.8 7.8L12 21l8.8-8.6a5.5 5.5 0 0 0 0-7.8z",
  crown: "M3 18h18 M3 18L2 7l6 4 4-7 4 7 6-4-1 11",
  shield: "M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z",
  trophy: "M8 21h8 M12 17v4 M7 4h10v5a5 5 0 0 1-10 0z M17 5h3v2a3 3 0 0 1-3 3 M7 5H4v2a3 3 0 0 0 3 3",
  rocket: "M5 15c-1.5 1.3-2 5-2 5s3.7-.5 5-2 M14 4c3-1 6-1 6-1s0 3-1 6l-6 6-5-5z M9 10l-4 1 3 3 M14 15l-1 4-3-3",
  fire: "M12 22a7 7 0 0 0 7-7c0-4-3-6-4-10-2 2-3 4-3 6-1-1-2-2-2-4-2 2-5 5-5 8a7 7 0 0 0 7 7z",
  bolt: "M13 2L3 14h9l-1 8 10-12h-9z",
  code: "M16 18l6-6-6-6 M8 6l-6 6 6 6",
  book: "M4 19.5A2.5 2.5 0 0 1 6.5 17H20V2H6.5A2.5 2.5 0 0 0 4 4.5z M4 19.5A2.5 2.5 0 0 0 6.5 22H20v-5",
  film: "M2 4h20v16H2z M7 4v16 M17 4v16 M2 9h5 M2 15h5 M17 9h5 M17 15h5",
  globe: "M12 22a10 10 0 1 0 0-20 10 10 0 0 0 0 20z M2 12h20 M12 2a15 15 0 0 1 0 20 M12 2a15 15 0 0 0 0 20",
  home: "M3 10l9-7 9 7v11h-6v-6H9v6H3z",
  team: "M17 21v-2a4 4 0 0 0-4-4H5a4 4 0 0 0-4 4v2 M9 11a4 4 0 1 0 0-8 4 4 0 0 0 0 8z M23 21v-2a4 4 0 0 0-3-3.9 M16 3.1a4 4 0 0 1 0 7.8",
  flag: "M4 22V4 M4 4h13l-2 4 2 4H4",
  bell: "M18 8a6 6 0 0 0-12 0c0 7-3 9-3 9h18s-3-2-3-9 M13.7 21a2 2 0 0 1-3.4 0",
  lock: "M5 11h14v10H5z M8 11V7a4 4 0 0 1 8 0v4",
};

/** Paths for the standard (Default) icons. */
const DEFAULTS: Record<string, string> = {
  server: "M3 4h18v6H3z M3 14h18v6H3z M7 7h.01 M7 17h.01",
  channel: "M4 9h16 M4 15h16 M10 3L8 21 M16 3l-2 18",
};

export const BUILTIN_ICONS = Object.keys(PATHS);

export const ICON_LABELS: Record<string, string> = {
  chat: "Chat", game: "Spiele", music: "Musik", headset: "Headset", mic: "Mikrofon", afk: "AFK",
  coffee: "Pause", star: "Stern", heart: "Herz", crown: "Krone", shield: "Schild", trophy: "Pokal",
  rocket: "Rakete", fire: "Feuer", bolt: "Blitz", code: "Code", book: "Buch", film: "Film",
  globe: "Welt", home: "Zuhause", team: "Team", flag: "Flagge", bell: "Glocke", lock: "Schloss",
};

function Svg({ d, size }: { d: string; size: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={2}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden
    >
      <path d={d} />
    </svg>
  );
}

// --- custom icons (fetched from the server, cached by content hash) ---

const urls = new Map<string, string>();
const requested = new Set<string>();
const listeners = new Set<() => void>();

export function iconArrived(id: string, url: string) {
  urls.set(id, url);
  listeners.forEach((l) => l());
}

function subscribe(l: () => void) {
  listeners.add(l);
  return () => listeners.delete(l);
}

function useCustomIcon(id: string | null): string | undefined {
  const url = useSyncExternalStore(subscribe, () => (id ? urls.get(id) : undefined));
  useEffect(() => {
    if (!id || urls.has(id) || requested.has(id)) return;
    requested.add(id);
    api
      .requestIcon(id)
      .then((u) => u && iconArrived(id, u))
      .catch(() => requested.delete(id));
  }, [id]);
  return url;
}

/** Renders an icon; `fallback` names the standard icon for Default. */
export function IconView({ icon, fallback, size = 16 }: { icon: Icon; fallback: string; size?: number }) {
  const customId = typeof icon === "object" && "Custom" in icon ? icon.Custom : null;
  const url = useCustomIcon(customId);
  if (customId) {
    return url ? (
      <img className="icon-img" src={url} width={size} height={size} alt="" />
    ) : (
      <Svg d={DEFAULTS[fallback] ?? PATHS[fallback]} size={size} />
    );
  }
  if (typeof icon === "object" && "Builtin" in icon && Object.hasOwn(PATHS, icon.Builtin)) {
    return <Svg d={PATHS[icon.Builtin]} size={size} />;
  }
  return <Svg d={DEFAULTS[fallback] ?? PATHS[fallback]} size={size} />;
}

// --- profile pictures (also cached by content hash) ---

const avatarRequested = new Set<string>();

export function avatarArrived(id: string, url: string) {
  iconArrived(id, url);
}

/** A user's picture, or the first letter of the name on a coloured disc. */
export function AvatarView({ id, name, size = 18 }: { id: string | null; name: string; size?: number }) {
  const url = useSyncExternalStore(subscribe, () => (id ? urls.get(id) : undefined));
  useEffect(() => {
    if (!id || urls.has(id) || avatarRequested.has(id)) return;
    avatarRequested.add(id);
    api
      .requestAvatar(id)
      .then((u) => u && avatarArrived(id, u))
      .catch(() => avatarRequested.delete(id));
  }, [id]);
  if (url) return <img className="avatar" src={url} width={size} height={size} alt="" />;
  let hue = 0;
  for (const ch of name) hue = (hue * 31 + ch.codePointAt(0)!) % 360;
  return (
    <span
      className="avatar letter"
      style={{ width: size, height: size, fontSize: size * 0.55, background: `hsl(${hue} 45% 40%)` }}
    >
      {[...name][0]?.toUpperCase() ?? "?"}
    </span>
  );
}

// --- upload ---

let pendingUpload: ((id: string) => void) | null = null;

export function iconUploaded(id: string) {
  pendingUpload?.(id);
  pendingUpload = null;
}

/** Scales any picked image to a 64×64 PNG in the browser before upload. */
async function toIconPng(file: File): Promise<number[]> {
  const bitmap = await createImageBitmap(file);
  const size = 64;
  const canvas = document.createElement("canvas");
  canvas.width = size;
  canvas.height = size;
  const ctx = canvas.getContext("2d");
  if (!ctx) throw new Error("Canvas nicht verfügbar");
  const scale = Math.min(size / bitmap.width, size / bitmap.height);
  const w = bitmap.width * scale;
  const h = bitmap.height * scale;
  ctx.drawImage(bitmap, (size - w) / 2, (size - h) / 2, w, h);
  const blob = await new Promise<Blob | null>((r) => canvas.toBlob(r, "image/png"));
  if (!blob) throw new Error("Bild konnte nicht umgewandelt werden");
  const bytes = new Uint8Array(await blob.arrayBuffer());
  if (bytes.length > 16 * 1024) throw new Error("Bild ist zu detailreich (über 16 KB nach dem Verkleinern)");
  return Array.from(bytes);
}

async function uploadIcon(file: File): Promise<string> {
  const data = await toIconPng(file);
  const id = new Promise<string>((resolve, reject) => {
    pendingUpload = resolve;
    setTimeout(() => reject(new Error("Server hat nicht geantwortet")), 10_000);
  });
  await api.send({ UploadIcon: { data } });
  return id;
}

export function IconPicker(p: { value: Icon; fallback: string; onChange: (icon: Icon) => void }) {
  const fileRef = useRef<HTMLInputElement>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const isSelected = (icon: Icon) => JSON.stringify(icon) === JSON.stringify(p.value);

  const pick = async (file: File | undefined) => {
    if (!file) return;
    setBusy(true);
    setError(null);
    try {
      p.onChange({ Custom: await uploadIcon(file) });
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
      if (fileRef.current) fileRef.current.value = "";
    }
  };

  return (
    <div className="icon-picker">
      <div className="icon-grid">
        <button
          className={isSelected("Default") ? "icon-choice selected" : "icon-choice"}
          title="Standard"
          onClick={() => p.onChange("Default")}
        >
          <IconView icon="Default" fallback={p.fallback} size={20} />
        </button>
        {BUILTIN_ICONS.map((name) => (
          <button
            key={name}
            className={isSelected({ Builtin: name }) ? "icon-choice selected" : "icon-choice"}
            title={ICON_LABELS[name] ?? name}
            onClick={() => p.onChange({ Builtin: name })}
          >
            <IconView icon={{ Builtin: name }} fallback={p.fallback} size={20} />
          </button>
        ))}
        {typeof p.value === "object" && "Custom" in p.value && (
          <button className="icon-choice selected" title="Eigenes Bild">
            <IconView icon={p.value} fallback={p.fallback} size={20} />
          </button>
        )}
      </div>
      <div className="icon-upload">
        <button onClick={() => fileRef.current?.click()} disabled={busy}>
          {busy ? "Lade hoch …" : "Eigenes Bild …"}
        </button>
        <span className="hint">PNG, JPEG, WebP oder GIF; wird auf 64×64 verkleinert</span>
        <input
          ref={fileRef}
          type="file"
          accept="image/png,image/jpeg,image/webp,image/gif"
          hidden
          onChange={(e) => pick(e.target.files?.[0])}
        />
      </div>
      {error && <p className="error">{error}</p>}
    </div>
  );
}

/** Small status symbols for the channel tree (same look on every platform, unlike emoji). */
const STATUS: Record<string, string> = {
  micOff: "M2 2l20 20 M9 9v3a3 3 0 0 0 5.1 2.1 M15 9.3V5a3 3 0 0 0-5.9-.8 M17 16.9A7 7 0 0 1 5 12v-2 M19 10v2a7 7 0 0 1-.1 1.2 M12 19v3 M8 22h8",
  soundOff: "M11 5L6 9H2v6h4l5 4V5z M23 9l-6 6 M17 9l6 6",
  away: "M21 12.8A9 9 0 1 1 11.2 3a7 7 0 0 0 9.8 9.8z",
  localMute: "M13.7 21a2 2 0 0 1-3.4 0 M18.6 13A17.9 17.9 0 0 1 18 8 M6.3 6.3A5.9 5.9 0 0 0 6 8c0 7-3 9-3 9h14 M18 8a6 6 0 0 0-9.3-5 M2 2l20 20",
  lock: "M5 11h14v10H5z M8 11V7a4 4 0 0 1 8 0v4",
  shieldSmall: "M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z",
  star: "M12 2l3.1 6.3 6.9 1-5 4.9 1.2 6.8L12 17.8 5.8 21l1.2-6.8-5-4.9 6.9-1z",
  hand: "M18 11V6a2 2 0 0 0-4 0v5 M14 10V4a2 2 0 0 0-4 0v6 M10 10.5V6a2 2 0 0 0-4 0v8 M18 8a2 2 0 1 1 4 0v6a8 8 0 0 1-8 8h-2c-2.8 0-4.5-.9-6-2.4l-3.6-3.6a2 2 0 0 1 2.8-2.8L7 15",
  noTalk: "M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3z M19 10v2a7 7 0 0 1-14 0v-2 M12 19v3 M8 22h8 M3 3l18 18",
  talker: "M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3z M19 10v2a7 7 0 0 1-14 0v-2 M12 19v3 M8 22h8",
  clip: "M21.4 11.1l-9.2 9.2a6 6 0 0 1-8.5-8.5l9.2-9.2a4 4 0 0 1 5.7 5.7l-9.2 9.2a2 2 0 0 1-2.8-2.8l8.5-8.5",
  file: "M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z M14 2v6h6",
  edit: "M12 20h9 M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4z",
  folder: "M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z",
  hourglass: "M6 2h12 M6 22h12 M7 2v4l5 6-5 6v4 M17 2v4l-5 6 5 6v4",
  clock: "M12 22a10 10 0 1 0 0-20 10 10 0 0 0 0 20z M12 6v6l4 2",
  trash: "M3 6h18 M8 6V4h8v2 M19 6l-1 14a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2L5 6 M10 11v6 M14 11v6",
};

export type StatusIconName = keyof typeof STATUS;

/** Toolbar symbols. */
const TOOL: Record<string, string> = {
  connect: "M12 22v-5 M9 8V2 M15 8V2 M18 8v5a4 4 0 0 1-4 4h-4a4 4 0 0 1-4-4V8z",
  disconnect:
    "M19 5l3-3 M2 22l3-3 M6.3 20.3a2.4 2.4 0 0 0 3.4 0L12 18l-6-6-2.3 2.3a2.4 2.4 0 0 0 0 3.4z M7.5 13.5L10 11 M10.5 16.5L13 14 M12 6l6 6 2.3-2.3a2.4 2.4 0 0 0 0-3.4l-2.6-2.6a2.4 2.4 0 0 0-3.4 0z",
  star: STATUS.star,
  chevron: "M6 9l6 6 6-6",
  mic: "M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3z M19 10v2a7 7 0 0 1-14 0v-2 M12 19v3 M8 22h8",
  micOff: STATUS.micOff,
  sound: "M11 5L6 9H2v6h4l5 4V5z M15.5 8.5a5 5 0 0 1 0 7 M19 5a10 10 0 0 1 0 14",
  soundOff: STATUS.soundOff,
  away: STATUS.away,
  hand: STATUS.hand,
  ptt: "M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3z M19 10v2a7 7 0 0 1-14 0v-2 M12 19v3 M8 22h8",
  channelAdd: "M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z M12 11v6 M9 14h6",
  invite: "M16 21v-2a4 4 0 0 0-4-4H5a4 4 0 0 0-4 4v2 M8.5 11a4 4 0 1 0 0-8 4 4 0 0 0 0 8z M20 8v6 M23 11h-6",
  files: "M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z",
  text: "M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z M14 2v6h6 M8 13h8 M8 17h5",
  message: "M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z",
  edit: "M17 3a2.8 2.8 0 0 1 4 4L7.5 20.5 2 22l1.5-5.5z",
  settings:
    "M12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6z M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 0 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 0 1-2.83-2.83l.06-.06A1.65 1.65 0 0 0 4.68 15a1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 0 1 2.83-2.83l.06.06A1.65 1.65 0 0 0 9 4.68a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 0 1 2.83 2.83l-.06.06A1.65 1.65 0 0 0 19.4 9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 0 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z",
};

export type ToolIconName = keyof typeof TOOL;

export function ToolIcon({ name, size = 18 }: { name: ToolIconName; size?: number }) {
  return <Svg d={TOOL[name]} size={size} />;
}

export function StatusIcon({
  name,
  title,
  tone,
  size = 13,
}: {
  name: StatusIconName;
  title: string;
  tone?: "danger" | "muted" | "warn";
  size?: number;
}) {
  return (
    <span className={`status-icon${tone ? ` ${tone}` : ""}`} title={title} aria-label={title}>
      <Svg d={STATUS[name]} size={size} />
    </span>
  );
}
