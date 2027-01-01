import { createContext, useContext, useState, type ReactNode } from "react";
import { channelLabel, codecKbps, DEFAULT_CODEC, OPEN_ACCESS, SILENT_CHANNEL, parseSpacer, spacerName, type ChannelLifetime, type SpacerAlign } from "./api";
import type {
  BanInfo,
  ChannelAccess,
  ChannelInfo,
  ClientInfo,
  ClientMsg,
  Codec,
  GroupView,
  Icon,
  PasswordChange,
  ServerSettings,
} from "./api";
import { IconPicker } from "./icons";

/** True inside a dialog's own window: dialogs fill it instead of floating over the app. */
export const InWindow = createContext(false);

export function Modal(p: { title: string; onClose: () => void; children: ReactNode; wide?: boolean }) {
  const inWindow = useContext(InWindow);
  if (inWindow) {
    return (
      <div className="modal in-window" onKeyDown={(e) => e.key === "Escape" && p.onClose()}>
        <h2>{p.title}</h2>
        {p.children}
      </div>
    );
  }
  return (
    <div className="backdrop" onMouseDown={(e) => e.target === e.currentTarget && p.onClose()}>
      <div className={p.wide ? "modal wide" : "modal"} onKeyDown={(e) => e.key === "Escape" && p.onClose()}>
        <h2>{p.title}</h2>
        {p.children}
      </div>
    </div>
  );
}

/** A bar with only a "Schließen" button: not needed in a window of its own,
 * which has its own close button. */
export function CloseActions({ onClose }: { onClose: () => void }) {
  if (useContext(InWindow)) return null;
  return (
    <div className="actions">
      <span className="grow" />
      <button className="primary" autoFocus onClick={onClose}>
        Schließen
      </button>
    </div>
  );
}

export function PromptDialog(p: {
  title: string;
  label: string;
  secret?: boolean;
  onOk: (value: string) => void;
  onClose: () => void;
}) {
  const [value, setValue] = useState("");
  const ok = () => {
    p.onOk(value);
    p.onClose();
  };
  return (
    <Modal title={p.title} onClose={p.onClose}>
      <label>
        {p.label}
        <input
          autoFocus
          type={p.secret ? "password" : "text"}
          value={value}
          onChange={(e) => setValue(e.target.value)}
          onKeyDown={(e) => e.key === "Enter" && ok()}
        />
      </label>
      <div className="actions">
        <button onClick={p.onClose}>Abbrechen</button>
        <button className="primary" onClick={ok}>
          OK
        </button>
      </div>
    </Modal>
  );
}

const ACCESS_ROWS: [keyof ChannelAccess, string][] = [
  ["join", "Betreten"],
  ["text", "Im Kanal schreiben"],
  ["subchannels", "Unterkanäle anlegen"],
];

/** Per action: everyone, or only the ticked groups. Admins are never restricted. */
function AccessEditor(p: { value: ChannelAccess; groups: GroupView[]; isDefault: boolean; onChange: (a: ChannelAccess) => void }) {
  const groups = p.groups.filter((g) => !g.full);
  return (
    <div className="access">
      {ACCESS_ROWS.map(([key, label]) => {
        const list = p.value[key];
        const locked = key === "join" && p.isDefault;
        return (
          <div key={key} className="access-row">
            <label className="check">
              <input
                type="checkbox"
                checked={list !== null}
                disabled={locked}
                onChange={(e) => p.onChange({ ...p.value, [key]: e.target.checked ? [] : null })}
              />
              {label} nur für bestimmte Gruppen
            </label>
            {locked && <p className="hint">Den Standardkanal müssen alle betreten dürfen.</p>}
            {list !== null && (
              <div className="access-groups">
                {groups.map((g) => (
                  <label key={g.id} className="check">
                    <input
                      type="checkbox"
                      checked={list.includes(g.id)}
                      onChange={(e) =>
                        p.onChange({
                          ...p.value,
                          [key]: e.target.checked ? [...list, g.id] : list.filter((x) => x !== g.id),
                        })
                      }
                    />
                    {g.name}
                  </label>
                ))}
              </div>
            )}
          </div>
        );
      })}
      <p className="hint">Admins dürfen immer alles.</p>
    </div>
  );
}

const LIFETIMES: [ChannelLifetime, string][] = [
  ["Permanent", "Dauerhaft"],
  ["SemiPermanent", "Bis zum Neustart des Servers"],
  ["Temporary", "Temporär (bis er leer ist)"],
];

export function ChannelDialog(p: {
  parent: number | null;
  parentName?: string;
  edit?: ChannelInfo;
  groups: GroupView[];
  isDefault: boolean;
  /** Names of the other channels on the same level (spacer names must be unique). */
  siblingNames: string[];
  /** Shown before the buttons (e.g. the channel's group members). */
  extra?: ReactNode;
  /** Kinds this channel may be (by rights and the parent's kind). */
  lifetimes: ChannelLifetime[];
  onSubmit: (msg: ClientMsg) => void;
  onClose: () => void;
}) {
  const [lifetime, setLifetime] = useState<ChannelLifetime>(
    p.edit?.lifetime ?? (p.lifetimes.includes("Permanent") ? "Permanent" : (p.lifetimes[0] ?? "Temporary")),
  );
  const [talkPower, setTalkPower] = useState(p.edit?.needed_talk_power ?? 0);
  const [access, setAccess] = useState<ChannelAccess>(p.edit?.access ?? OPEN_ACCESS);
  const existingSpacer = p.edit ? parseSpacer(p.edit.name) : null;
  const [isSpacer, setIsSpacer] = useState(!!existingSpacer);
  const [align, setAlign] = useState<SpacerAlign>(existingSpacer?.align ?? "center");
  const [spacerText, setSpacerText] = useState(existingSpacer?.text ?? "");
  const [name, setName] = useState(existingSpacer ? existingSpacer.text.trim() : (p.edit?.name ?? ""));
  const shownSpacer = align === "repeat" ? spacerText || "─" : spacerText;
  /** The name sent to the server: plain, or TeamSpeak spacer syntax. */
  const finalName = (() => {
    if (!isSpacer) return name;
    if (p.edit && existingSpacer && existingSpacer.align === align && existingSpacer.text === spacerText) return p.edit.name;
    return spacerName(align, align === "repeat" ? shownSpacer : spacerText || " ", p.siblingNames);
  })();
  const [topic, setTopic] = useState(p.edit?.topic ?? "");
  const [password, setPassword] = useState("");
  const [removePassword, setRemovePassword] = useState(false);
  const [codec, setCodec] = useState<Codec>(p.edit?.codec ?? DEFAULT_CODEC);
  const [icon, setIcon] = useState<Icon>(p.edit?.icon ?? "Default");

  const valid = isSpacer || !!name.trim();
  const submit = () => {
    if (!valid) return;
    const name = finalName;
    if (p.edit) {
      p.onSubmit({
        EditChannel: {
          channel: p.edit.id,
          name: name !== p.edit.name ? name : null,
          topic: topic !== p.edit.topic ? topic : null,
          password: removePassword ? "" : password ? password : null,
          codec: p.edit.codec.kind !== codec.kind || p.edit.codec.quality !== codec.quality ? codec : null,
          icon: JSON.stringify(icon) !== JSON.stringify(p.edit.icon) ? icon : null,
          needed_talk_power: talkPower !== p.edit.needed_talk_power ? talkPower : null,
          access: JSON.stringify(access) !== JSON.stringify(p.edit.access) ? access : null,
          lifetime: lifetime !== p.edit.lifetime ? lifetime : null,
        },
      });
    } else {
      p.onSubmit({
        CreateChannel: {
          parent: p.parent,
          name,
          topic,
          password: password || null,
          codec,
          icon,
          needed_talk_power: talkPower,
          access,
          lifetime,
        },
      });
    }
    p.onClose();
  };

  const title = p.edit
    ? existingSpacer
      ? "Trenner bearbeiten"
      : `Kanal „${p.edit.name}“ bearbeiten`
    : p.parentName
      ? `Unterkanal in „${p.parentName}“`
      : "Kanal erstellen";

  return (
    <Modal title={title} onClose={p.onClose}>
      <div className="radios">
        <label className="check">
          <input
            type="radio"
            checked={!isSpacer}
            onChange={() => {
              setIsSpacer(false);
              if (!name.trim()) setName(spacerText.trim());
            }}
          />
          Normaler Kanal
        </label>
        <label className="check">
          <input
            type="radio"
            checked={isSpacer}
            onChange={() => {
              setIsSpacer(true);
              if (!spacerText) setSpacerText(name);
            }}
          />
          Trenner (Zwischenüberschrift oder Linie im Kanalbaum)
        </label>
      </div>
      {isSpacer ? (
        <>
          <label>
            {align === "repeat" ? "Zeichen (wird über die ganze Breite wiederholt)" : "Text"}
            <input
              autoFocus
              maxLength={align === "repeat" ? 4 : 48}
              value={spacerText}
              placeholder={align === "repeat" ? "─" : "z. B. Gaming"}
              onChange={(e) => setSpacerText(e.target.value)}
            />
          </label>
          <div className="radios">
            {ALIGNMENTS.map(([value, label]) => (
              <label key={value} className="check">
                <input type="radio" checked={align === value} onChange={() => setAlign(value)} />
                {label}
              </label>
            ))}
          </div>
          <div className="spacer-preview" title="Vorschau">
            <SpacerLine align={align} text={shownSpacer || "\u00a0"} />
          </div>
        </>
      ) : (
        <label>
          Name
          <input autoFocus maxLength={64} value={name} onChange={(e) => setName(e.target.value)} />
        </label>
      )}
      {p.lifetimes.length > 1 && (
        <label>
          Bestehen
          <select value={lifetime} onChange={(e) => setLifetime(e.target.value as ChannelLifetime)}>
            {LIFETIMES.filter(([l]) => p.lifetimes.includes(l)).map(([l, label]) => (
              <option key={l} value={l}>
                {label}
              </option>
            ))}
          </select>
        </label>
      )}
      {lifetime !== "Permanent" && (
        <p className="hint">
          {lifetime === "Temporary"
            ? p.edit
              ? "Der Kanal wird gelöscht, sobald niemand mehr darin oder in seinen Unterkanälen ist."
              : "Du kommst direkt in den Kanal. Er wird gelöscht, sobald niemand mehr darin ist."
            : "Der Kanal verschwindet, wenn der Server neu startet."}
        </p>
      )}
      <label>
        Thema
        <input maxLength={256} value={topic} onChange={(e) => setTopic(e.target.value)} />
      </label>
      <label>
        {p.edit?.has_password ? "Neues Passwort (leer = unverändert)" : "Passwort (optional)"}
        <input
          type="password"
          value={password}
          disabled={removePassword}
          onChange={(e) => setPassword(e.target.value)}
          onKeyDown={(e) => e.key === "Enter" && submit()}
        />
      </label>
      {p.edit?.has_password && (
        <label className="check">
          <input type="checkbox" checked={removePassword} onChange={(e) => setRemovePassword(e.target.checked)} />
          Passwort entfernen
        </label>
      )}
      <fieldset>
        <legend>Audioqualität</legend>
        <div className="radios">
          <label className="check">
            <input type="radio" checked={codec.kind === "Voice"} onChange={() => setCodec({ ...codec, kind: "Voice" })} />
            Sprache
          </label>
          <label className="check">
            <input type="radio" checked={codec.kind === "Music"} onChange={() => setCodec({ ...codec, kind: "Music" })} />
            Musik
          </label>
        </div>
        <label>
          Qualität: Stufe {codec.quality} ({codecKbps(codec)} kbit/s pro Sprecher)
          <input
            type="range"
            min={0}
            max={10}
            step={1}
            value={codec.quality}
            onChange={(e) => setCodec({ ...codec, quality: Number(e.target.value) })}
          />
        </label>
        <p className="hint">
          {codec.kind === "Music"
            ? "Für Musik und Streams. Die Rauschunterdrückung ist in diesem Kanal aus."
            : "Für Gespräche. Stufe 6 reicht für sehr gute Sprachqualität."}
        </p>
      </fieldset>
      <fieldset>
        <legend>Rechte</legend>
        <label>
          Wer darf sprechen?
          <select
            value={talkPower === SILENT_CHANNEL ? "silent" : talkPower > 0 ? "power" : "all"}
            onChange={(e) =>
              setTalkPower(e.target.value === "silent" ? SILENT_CHANNEL : e.target.value === "power" ? 50 : 0)
            }
          >
            <option value="all">Alle</option>
            <option value="power">Nur mit genügend Sprechkraft (moderiert)</option>
            <option value="silent">Niemand – stiller Kanal (z. B. AFK oder Lobby)</option>
          </select>
        </label>
        {talkPower !== SILENT_CHANNEL && talkPower > 0 && (
          <>
            <label>
              Benötigte Sprechkraft
              <input
                type="number"
                min={1}
                max={10000}
                value={talkPower}
                onChange={(e) => setTalkPower(Math.max(1, Math.min(10000, Math.round(Number(e.target.value) || 1))))}
              />
            </label>
            <p className="hint">
              Wer weniger Sprechkraft hat, ist hier nicht zu hören, bis ein Moderator ihm Sprecherlaubnis gibt. Die
              Sprechkraft einer Gruppe stellst du unter „Gruppen & Rechte“ ein. Admins dürfen immer sprechen.
            </p>
          </>
        )}
        {talkPower === SILENT_CHANNEL && (
          <p className="hint">Hier ist niemand zu hören – auch keine Admins. Zuhören und schreiben geht weiter.</p>
        )}
        <AccessEditor value={access} groups={p.groups} isDefault={p.isDefault} onChange={setAccess} />
      </fieldset>
      <fieldset>
        <legend>Icon</legend>
        <IconPicker value={icon} fallback="channel" onChange={setIcon} />
      </fieldset>
      {p.extra}
      <div className="actions">
        <button onClick={p.onClose}>Abbrechen</button>
        <button className="primary" disabled={!valid} onClick={submit}>
          {p.edit ? "Speichern" : "Erstellen"}
        </button>
      </div>
    </Modal>
  );
}

const ALIGNMENTS: [SpacerAlign, string][] = [
  ["center", "Mitte"],
  ["left", "Links"],
  ["right", "Rechts"],
  ["repeat", "Linie"],
];

export function VolumeDialog(p: {
  client: ClientInfo;
  initial: number;
  onChange: (v: number) => void;
  onClose: () => void;
}) {
  const [v, setV] = useState(p.initial);
  return (
    <Modal title={`Lautstärke für ${p.client.nickname}`} onClose={p.onClose}>
      <label>
        {Math.round(v * 100)} %
        <input
          type="range"
          min={0}
          max={2}
          step={0.05}
          value={v}
          onChange={(e) => setV(Number(e.target.value))}
          onPointerUp={() => p.onChange(v)}
          onKeyUp={() => p.onChange(v)}
        />
      </label>
      <div className="actions">
        <button
          onClick={() => {
            setV(1);
            p.onChange(1);
          }}
        >
          Zurücksetzen
        </button>
        <button className="primary" onClick={p.onClose}>
          Schließen
        </button>
      </div>
    </Modal>
  );
}

const BAN_DURATIONS: [string, number | null][] = [
  ["1 Stunde", 3600],
  ["1 Tag", 86400],
  ["7 Tage", 7 * 86400],
  ["30 Tage", 30 * 86400],
  ["Dauerhaft", null],
];

export function BanDialog(p: {
  client: ClientInfo;
  onSubmit: (msg: ClientMsg) => void;
  onClose: () => void;
}) {
  const [reason, setReason] = useState("");
  const [duration, setDuration] = useState<number | null>(86400);
  const [banIp, setBanIp] = useState(false);
  const submit = () => {
    p.onSubmit({ BanClient: { client: p.client.id, reason, duration_secs: duration, ban_ip: banIp } });
    p.onClose();
  };
  return (
    <Modal title={`${p.client.nickname} bannen`} onClose={p.onClose}>
      <label>
        Grund (optional)
        <input autoFocus maxLength={256} value={reason} onChange={(e) => setReason(e.target.value)} />
      </label>
      <label>
        Dauer
        <select
          value={duration ?? "permanent"}
          onChange={(e) => setDuration(e.target.value === "permanent" ? null : Number(e.target.value))}
        >
          {BAN_DURATIONS.map(([label, secs]) => (
            <option key={label} value={secs ?? "permanent"}>
              {label}
            </option>
          ))}
        </select>
      </label>
      <label className="check">
        <input type="checkbox" checked={banIp} onChange={(e) => setBanIp(e.target.checked)} />
        Auch die IP-Adresse sperren
      </label>
      {banIp && (
        <p className="hint">
          Sperrt jeden ohne Bann-Recht, der über dieselbe Internetverbindung kommt, z. B. alle im selben Haushalt. Hilft
          gegen Störer, die sich einfach eine neue Identität erzeugen.
        </p>
      )}
      <div className="actions">
        <button onClick={p.onClose}>Abbrechen</button>
        <button className="danger" onClick={submit}>
          Bannen
        </button>
      </div>
    </Modal>
  );
}

const date = (secs: number) =>
  new Date(secs * 1000).toLocaleString([], { dateStyle: "short", timeStyle: "short" });

export function BanListDialog(p: { bans: BanInfo[] | null; onUnban: (id: number) => void; onClose: () => void }) {
  return (
    <Modal title="Bannliste" onClose={p.onClose} wide>
      {p.bans === null ? (
        <p className="hint">Lade …</p>
      ) : p.bans.length === 0 ? (
        <p className="hint">Niemand ist gebannt.</p>
      ) : (
        <table className="bans">
          <thead>
            <tr>
              <th>Name</th>
              <th>Grund</th>
              <th>Bis</th>
              <th>Von</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {p.bans.map((b) => (
              <tr key={b.id}>
                <td title={b.uid ?? undefined}>
                  {b.nickname}
                  {b.ip && <span className="tag">IP</span>}
                </td>
                <td>{b.reason || "–"}</td>
                <td>{b.expires_at ? date(b.expires_at) : "dauerhaft"}</td>
                <td>{b.banned_by}</td>
                <td>
                  <button className="small" onClick={() => p.onUnban(b.id)}>
                    Entbannen
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      <CloseActions onClose={p.onClose} />
    </Modal>
  );
}

export function ServerSettingsDialog(p: {
  channels: ChannelInfo[];
  current: ServerSettings | null;
  /** Instance admins aren't bound by the quota's permissions. */
  instanceAdmin: boolean;
  onSubmit: (msg: ClientMsg) => void;
  onClose: () => void;
}) {
  const [s, setS] = useState<ServerSettings | null>(p.current);
  const [password, setPassword] = useState("");
  const [removePassword, setRemovePassword] = useState(false);
  const [advanced, setAdvanced] = useState(false);

  // The settings arrive asynchronously after opening the dialog.
  if (s === null && p.current !== null) setS(p.current);
  if (s === null) {
    return (
      <Modal title="Server bearbeiten" onClose={p.onClose}>
        <p className="hint">Lade …</p>
      </Modal>
    );
  }
  const set = <K extends keyof ServerSettings>(k: K, v: ServerSettings[K]) => setS({ ...s, [k]: v });
  const num = (k: "max_clients" | "max_channels" | "min_security_level", min: number, max: number) => (
    <input
      type="number"
      min={min}
      max={max}
      value={s[k]}
      onChange={(e) => set(k, Math.max(min, Math.min(max, Number(e.target.value) || min)))}
    />
  );
  const submit = () => {
    const change: PasswordChange = removePassword ? "Remove" : password ? { Set: password } : "Keep";
    const { has_password: _, quota: _q, channel_files_disabled_by_operator: _o, ...rest } = s;
    p.onSubmit({ SetServerSettings: { ...rest, password: change } });
    p.onClose();
  };
  return (
    <Modal title="Server bearbeiten" onClose={p.onClose} wide>
      <label>
        Name
        <input
          autoFocus
          maxLength={64}
          value={s.name}
          disabled={!s.quota.rename && !p.instanceAdmin}
          title={!s.quota.rename && !p.instanceAdmin ? "Umbenennen ist für diesen Server nicht freigegeben" : undefined}
          onChange={(e) => set("name", e.target.value)}
        />
      </label>
      <label>
        Beschreibung (wird beim Betreten angezeigt)
        <textarea
          rows={4}
          maxLength={1024}
          value={s.description}
          onChange={(e) => set("description", e.target.value)}
        />
      </label>
      <label>
        Standardkanal (hier landen neue Nutzer)
        <select value={s.default_channel} onChange={(e) => set("default_channel", Number(e.target.value))}>
          {p.channels.map((c) => (
            <option key={c.id} value={c.id}>
              {channelLabel(c.name)}
            </option>
          ))}
        </select>
      </label>
      <div className="grid">
        <label>
          Maximale Nutzer
          {num("max_clients", 1, s.quota.max_clients)}
        </label>
        <label>
          {s.has_password ? "Neues Server-Passwort (leer = unverändert)" : "Server-Passwort (leer = öffentlich)"}
          <input
            type="password"
            maxLength={128}
            value={password}
            disabled={removePassword || (!s.quota.server_password && !p.instanceAdmin)}
            onChange={(e) => setPassword(e.target.value)}
          />
        </label>
      </div>
      {s.has_password && (
        <label className="check">
          <input type="checkbox" checked={removePassword} onChange={(e) => setRemovePassword(e.target.checked)} />
          Passwort entfernen (Server wird öffentlich)
        </label>
      )}
      <label className="check">
        <input type="checkbox" checked={s.chat_history} onChange={(e) => set("chat_history", e.target.checked)} />
        Chatverlauf speichern (Server- und Kanal-Chat, die letzten 100 Nachrichten je Kanal; Abschalten löscht ihn)
      </label>
      {s.channel_files_disabled_by_operator || s.quota.channel_files_bytes === 0 ? (
        <p className="hint">
          Dateiablage in Kanälen: {s.channel_files_disabled_by_operator ? "vom Betreiber abgeschaltet" : "von der Instanz nicht freigegeben"}.
        </p>
      ) : (
        <label className="check">
          <input type="checkbox" checked={s.channel_files} onChange={(e) => set("channel_files", e.target.checked)} />
          Dateiablage in Kanälen (bis {Math.round(s.quota.channel_files_bytes / (1024 * 1024 * 1024))} GB; wer was darf,
          steht unter Gruppen & Rechte)
        </label>
      )}
      <fieldset>
        <legend>Server-Icon</legend>
        <IconPicker value={s.icon} fallback="server" onChange={(icon) => set("icon", icon)} />
      </fieldset>
      <button className="link" onClick={() => setAdvanced(!advanced)}>
        {advanced ? "▾" : "▸"} Erweitert
      </button>
      {advanced && (
        <div className="grid">
          <label>
            Maximale Kanäle
            {num("max_channels", 1, s.quota.max_channels)}
          </label>
          <label>
            Sicherheitsstufe für Identitäten (0–26)
            {num("min_security_level", 0, 26)}
          </label>
          <p className="hint">
            Höhere Sicherheitsstufen erschweren das massenhafte Erzeugen von Identitäten, verlängern aber das erste
            Verbinden neuer Nutzer (ab ca. 24 spürbar).
          </p>
        </div>
      )}
      <div className="actions">
        <button onClick={p.onClose}>Abbrechen</button>
        <button className="primary" disabled={!s.name.trim()} onClick={submit}>
          Speichern
        </button>
      </div>
    </Modal>
  );
}

/** A spacer row: aligned text, or the text repeated across the width. */
export function SpacerLine({ align, text }: { align: SpacerAlign; text: string }) {
  const shown = align === "repeat" ? (text || "─").repeat(Math.ceil(240 / Math.max(1, text.length || 1))) : text;
  return <div className={`spacer-line ${align}`}>{shown}</div>;
}
