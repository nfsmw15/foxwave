// What is known about the channel, user or server picked in the tree.
import type { ReactNode } from "react";
import {
  channelLabel,
  codecLabel,
  cssColor,
  parseSpacer,
  permsIn,
  SILENT_CHANNEL,
  type ChannelInfo,
  type ClientInfo,
  type Snapshot,
} from "./api";
import { AvatarView, IconView, ToolIcon, type ToolIconName } from "./icons";
import { Markup } from "./markup";

export type Selection = { kind: "server" } | { kind: "channel"; id: number } | { kind: "client"; id: number };

interface Props {
  snap: Snapshot;
  selection: Selection | null;
  /** Text of the shown channel's description, null while it is fetched. */
  description: string | null;
  profile: { client: number; about: string } | null;
  /** Address of the shown user, only for those who may ban. */
  address: string | null;
  onJoin: (ch: ChannelInfo) => void;
  onFiles: (ch: ChannelInfo) => void;
  onEdit: (ch: ChannelInfo) => void;
  onDescribe: (ch: ChannelInfo) => void;
  onMessage: (c: ClientInfo) => void;
  onEditProfile: () => void;
}

/** The selected thing, or the own channel if nothing (that still exists) is. */
export function resolveSelection(snap: Snapshot, s: Selection | null): Selection | null {
  if (!snap.connected) return null;
  if (s?.kind === "server") return s;
  if (s?.kind === "channel" && snap.channels.some((c) => c.id === s.id)) return s;
  if (s?.kind === "client" && snap.clients.some((c) => c.id === s.id)) return s;
  const mine = snap.clients.find((c) => c.id === snap.my_id)?.channel;
  return mine === undefined ? { kind: "server" } : { kind: "channel", id: mine };
}

const LIFETIME = { Permanent: null, SemiPermanent: "bis zum Neustart des Servers", Temporary: "temporär" };

function Panel(p: { icon: ReactNode; title: string; sub?: string; facts: (string | null)[]; buttons?: ReactNode; children?: ReactNode }) {
  return (
    <div className="info">
      <div className="info-head">
        <div className="info-icon">{p.icon}</div>
        <div className="info-title">
          <h2>{p.title}</h2>
          {p.sub && <p>{p.sub}</p>}
        </div>
        <div className="info-buttons">{p.buttons}</div>
      </div>
      <div className="info-facts">{p.facts.filter(Boolean).join("  ·  ")}</div>
      {p.children}
    </div>
  );
}

/** Quiet on purpose: what the panel is about are the infos. */
function Tool(p: { icon: ToolIconName; label: string; onClick: () => void }) {
  return (
    <button className="info-tool" title={p.label} aria-label={p.label} onClick={p.onClick}>
      <ToolIcon name={p.icon} />
    </button>
  );
}

const users = (n: number) => (n === 1 ? "1 Nutzer" : `${n} Nutzer`);

export function InfoPanel(p: Props) {
  const { snap } = p;
  const s = resolveSelection(snap, p.selection);
  if (!s) return null;

  if (s.kind === "server")
    return (
      <Panel
        icon={<IconView icon={snap.server_icon} fallback="server" size={30} />}
        title={snap.server_name}
        facts={[
          `${snap.clients.length} von ${snap.max_clients} Nutzern`,
          `${snap.channels.filter((c) => !parseSpacer(c.name)).length} Kanäle`,
          snap.has_password ? "mit Passwort" : "öffentlich",
          snap.address,
          `Version ${snap.server_version}`,
        ]}
      >
        {snap.description && <Markup text={snap.description} />}
      </Panel>
    );

  if (s.kind === "client") {
    const c = snap.clients.find((x) => x.id === s.id)!;
    const channel = snap.channels.find((x) => x.id === c.channel);
    const channelGroup = snap.channel_groups?.find((g) => g.id === c.channel_group);
    const about = p.profile?.client === c.id ? p.profile.about : "";
    return (
      <Panel
        icon={<AvatarView id={c.avatar} name={c.nickname} size={48} />}
        title={c.nickname}
        sub={c.status}
        facts={[
          snap.groups.find((g) => g.id === c.group)?.name ?? null,
          channelGroup && c.channel_group !== snap.default_channel_group ? `${channelGroup.name} in diesem Kanal` : null,
          channel ? `in „${channelLabel(channel.name)}“` : null,
          c.away === null ? null : c.away ? `abwesend: ${c.away}` : "abwesend",
          p.address ? `${p.address.includes(":") ? "IPv6" : "IPv4"}: ${p.address}` : null,
          c.deafened ? "Ton aus" : c.muted ? "Mikrofon aus" : null,
        ]}
        buttons={
          c.id === snap.my_id ? (
            <Tool icon="edit" label="Profil bearbeiten …" onClick={p.onEditProfile} />
          ) : (
            <Tool icon="message" label="Private Nachricht" onClick={() => p.onMessage(c)} />
          )
        }
      >
        {about && <Markup text={about} />}
      </Panel>
    );
  }

  const ch = snap.channels.find((x) => x.id === s.id)!;
  const here = permsIn(snap, ch.id);
  const mine = snap.clients.find((c) => c.id === snap.my_id)?.channel;
  const color = cssColor(ch.style.color);
  return (
    <Panel
      icon={
        <span style={{ color, display: "flex" }}>
          <IconView icon={ch.icon} fallback={ch.has_password ? "lock" : ch.codec.kind === "Music" ? "music" : "channel"} size={28} />
        </span>
      }
      title={channelLabel(ch.name)}
      sub={ch.topic}
      facts={[
        ch.needed_talk_power === SILENT_CHANNEL
          ? "Niemand kann sprechen"
          : ch.needed_talk_power > 0
            ? `Sprechen ab Sprechkraft ${ch.needed_talk_power}`
            : "Alle dürfen sprechen",
        codecLabel(ch.codec),
        users(snap.clients.filter((c) => c.channel === ch.id).length),
        ch.has_password ? "mit Passwort" : null,
        ch.access.join !== null ? "nur für bestimmte Gruppen" : null,
        LIFETIME[ch.lifetime],
      ]}
      buttons={
        <>
          {mine !== ch.id && <button onClick={() => p.onJoin(ch)}>Betreten</button>}
          {snap.channel_files && here.browse_files && <Tool icon="files" label="Dateien …" onClick={() => p.onFiles(ch)} />}
          {here.edit_channel && (
            <>
              <Tool icon="text" label="Beschreibung …" onClick={() => p.onDescribe(ch)} />
              <Tool icon="settings" label="Kanal bearbeiten …" onClick={() => p.onEdit(ch)} />
            </>
          )}
        </>
      }
    >
      {ch.description !== 0 &&
        (p.description === null ? <p className="hint">Lade …</p> : <Markup text={p.description} />)}
      {ch.description === 0 && here.edit_channel && (
        <p className="hint">Noch keine Beschreibung. Hier ist Platz für Regeln, Links und Termine.</p>
      )}
    </Panel>
  );
}
