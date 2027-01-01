// Own profile (stored in the client, sent to every server) and viewing others'.
import { useRef, useState } from "react";
import { channelLabel, errorText, type ClientInfo, type Profile, type Settings, type Snapshot } from "./api";
import { Modal } from "./Dialogs";
import { CopyButton } from "./CopyButton";
import { AvatarView } from "./icons";
import { Markup } from "./markup";
import { MarkupEditor, textLength } from "./MarkupEditor";

/** Same limit as `MAX_ABOUT_LEN` in the protocol; the server cuts off the rest. */
const MAX_ABOUT = 500;

/** Same limits as `validate_avatar` on the server. */
const AVATAR_PX = 128;
const AVATAR_BYTES = 16 * 1024;

/** Crops the picked image to a centred square and encodes a small JPEG. */
async function toAvatar(file: File): Promise<string> {
  const bitmap = await createImageBitmap(file);
  const canvas = document.createElement("canvas");
  canvas.width = AVATAR_PX;
  canvas.height = AVATAR_PX;
  const ctx = canvas.getContext("2d");
  if (!ctx) throw new Error("Canvas nicht verfügbar");
  const side = Math.min(bitmap.width, bitmap.height);
  ctx.fillStyle = "#23262e"; // JPEG has no transparency
  ctx.fillRect(0, 0, AVATAR_PX, AVATAR_PX);
  ctx.drawImage(bitmap, (bitmap.width - side) / 2, (bitmap.height - side) / 2, side, side, 0, 0, AVATAR_PX, AVATAR_PX);
  for (const quality of [0.9, 0.8, 0.7, 0.55, 0.4]) {
    const blob = await new Promise<Blob | null>((r) => canvas.toBlob(r, "image/jpeg", quality));
    if (blob && blob.size <= AVATAR_BYTES) {
      const bytes = new Uint8Array(await blob.arrayBuffer());
      let binary = "";
      bytes.forEach((b) => (binary += String.fromCharCode(b)));
      return btoa(binary);
    }
  }
  throw new Error("Bild ließ sich nicht klein genug speichern");
}

export function ProfileEditDialog(p: {
  settings: Settings;
  onSave: (s: Settings) => Promise<void>;
  onClose: () => void;
}) {
  const [profile, setProfile] = useState<Profile>(p.settings.profile);
  const [error, setError] = useState<string | null>(null);
  const fileRef = useRef<HTMLInputElement>(null);
  const aboutLength = textLength(profile.about);
  const preview = profile.avatar ? `data:image/jpeg;base64,${profile.avatar}` : null;

  const pick = async (file: File | undefined) => {
    if (!file) return;
    try {
      setProfile({ ...profile, avatar: await toAvatar(file) });
      setError(null);
    } catch (e) {
      setError(errorText(e));
    }
  };

  const save = async () => {
    try {
      await p.onSave({ ...p.settings, profile });
      p.onClose();
    } catch (e) {
      setError(errorText(e));
    }
  };

  return (
    <Modal title="Mein Profil" onClose={p.onClose}>
      <p className="hint">Dein Profil gilt für alle Server, mit denen du dich verbindest.</p>
      <div className="profile-avatar-edit">
        {preview ? (
          <img className="avatar large" src={preview} alt="" />
        ) : (
          <AvatarView id={null} name={p.settings.nickname || "?"} size={96} />
        )}
        <div className="profile-avatar-buttons">
          <button onClick={() => fileRef.current?.click()}>Bild wählen …</button>
          {profile.avatar && <button onClick={() => setProfile({ ...profile, avatar: null })}>Bild entfernen</button>}
          <span className="hint">Wird quadratisch zugeschnitten und auf 128×128 verkleinert.</span>
        </div>
        <input
          ref={fileRef}
          type="file"
          accept="image/png,image/jpeg,image/webp,image/gif"
          hidden
          onChange={(e) => pick(e.target.files?.[0])}
        />
      </div>
      <label>
        Status
        <input
          maxLength={80}
          placeholder="z. B. „Zocke gerade“"
          value={profile.status}
          onChange={(e) => setProfile({ ...profile, status: e.target.value })}
        />
      </label>
      <div className="field-label">Über mich</div>
      <MarkupEditor
        label="Über mich"
        value={profile.about}
        placeholder="Was spielst du, wann bist du da …"
        onChange={(about) => setProfile({ ...profile, about })}
      />
      {error && <p className="error">{error}</p>}
      <div className="actions">
        <span className={aboutLength > MAX_ABOUT ? "error" : "hint"}>
          {aboutLength} von {MAX_ABOUT} Zeichen
        </span>
        <span className="grow" />
        <button onClick={p.onClose}>Abbrechen</button>
        <button className="primary" disabled={aboutLength > MAX_ABOUT} onClick={save}>
          Speichern
        </button>
      </div>
    </Modal>
  );
}

function duration(secs: number): string {
  if (secs < 60) return "gerade eben";
  const mins = Math.floor(secs / 60);
  if (mins < 60) return `seit ${mins} min`;
  const hours = Math.floor(mins / 60);
  if (hours < 24) return `seit ${hours} h ${mins % 60} min`;
  return `seit ${Math.floor(hours / 24)} Tagen`;
}

export function ProfileViewDialog(p: {
  client: ClientInfo;
  snap: Snapshot;
  /** From the server; null while loading. */
  info: { about: string; connected_secs: number } | null;
  onMessage: (c: ClientInfo) => void;
  onClose: () => void;
}) {
  const c = p.snap.clients.find((x) => x.id === p.client.id) ?? p.client;
  const online = p.snap.clients.some((x) => x.id === c.id);
  const group = p.snap.groups.find((g) => g.id === c.group)?.name ?? "–";
  const channelName = p.snap.channels.find((ch) => ch.id === c.channel)?.name;
  const channel = channelName ? channelLabel(channelName) : "–";
  return (
    <Modal title="Profil" onClose={p.onClose}>
      <div className="profile-head">
        <AvatarView id={c.avatar} name={c.nickname} size={96} />
        <div>
          <h3>{c.nickname}</h3>
          {c.status && <p className="profile-status">{c.status}</p>}
          {c.away !== null && <p className="hint">Abwesend{c.away ? `: ${c.away}` : ""}</p>}
        </div>
      </div>
      {p.info?.about && (
        <div className="profile-about">
          <Markup text={p.info.about} />
        </div>
      )}
      <dl className="profile-facts">
        <dt>Gruppe</dt>
        <dd>{group}</dd>
        <dt>Kanal</dt>
        <dd>{channel}</dd>
        <dt>Verbunden</dt>
        <dd>{!online ? "offline" : p.info ? duration(p.info.connected_secs) : "…"}</dd>
        <dt>Identität</dt>
        <dd className="profile-uid">
          <span className="mono" title={c.uid}>
            {c.uid.slice(0, 16)}…
          </span>
          <CopyButton text={c.uid} />
        </dd>
      </dl>
      <div className="actions">
        {c.id !== p.snap.my_id && online && (
          <button
            onClick={() => {
              p.onMessage(c);
              p.onClose();
            }}
          >
            Private Nachricht
          </button>
        )}
        <span className="grow" />
        <button className="primary" onClick={p.onClose}>
          Schließen
        </button>
      </div>
    </Modal>
  );
}
