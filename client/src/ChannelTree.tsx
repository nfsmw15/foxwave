import { codecLabel, cssColor, parseSpacer, permsIn, SILENT_CHANNEL } from "./api";
import { useState, type DragEvent } from "react";
import { SpacerLine } from "./Dialogs";
import { AvatarView, IconView, StatusIcon } from "./icons";
import type { Selection } from "./InfoPanel";
import type { ChannelInfo, ClientInfo, GroupView, Snapshot } from "./api";

interface Props {
  snap: Snapshot;
  speaking: Set<number>;
  selected: Selection | null;
  onSelect: (s: Selection) => void;
  onJoin: (ch: ChannelInfo) => void;
  onChannelMenu: (ch: ChannelInfo, x: number, y: number) => void;
  onClientMenu: (c: ClientInfo, x: number, y: number) => void;
  onServerMenu: (x: number, y: number) => void;
  /** Right click on the free space around the channels. */
  onEmptyMenu: (x: number, y: number) => void;
  onMove: (c: ClientInfo, ch: ChannelInfo) => void;
  groupName: (id: number) => string;
  /** uids muted locally by us */
  localMutes: string[];
  /** Talk power of a group, for marking who can't be heard. */
  groupTalkPower: (id: number) => number;
  groupFull: (id: number) => boolean;
  onClientOpen: (c: ClientInfo) => void;
  /** A channel was dropped: before/after another channel, into it, or (target null) onto the server. */
  onMoveChannel: (channel: number, target: ChannelInfo | null, zone: DropZone) => void;
}

export type DropZone = "before" | "after" | "into";

/** Where on a row a dragged channel lands: top third before, bottom third
 * after, middle into (spacers too: they are channels like any other). */
function zoneAt(e: DragEvent<HTMLElement>): DropZone {
  const r = e.currentTarget.getBoundingClientRect();
  const y = (e.clientY - r.top) / r.height;
  if (y < 0.3) return "before";
  if (y > 0.7) return "after";
  return "into";
}

const byOrder = (a: ChannelInfo, b: ChannelInfo) => a.order - b.order || a.name.localeCompare(b.name);

export function ChannelTree(p: Props) {
  const [drop, setDrop] = useState<{ id: number | "server"; zone: DropZone } | null>(null);
  const draggingChannel = (e: DragEvent) => e.dataTransfer.types.includes("text/channel");
  const isSelected = (kind: "channel" | "client", id: number) => p.selected?.kind === kind && p.selected.id === id;
  const children = new Map<number | null, ChannelInfo[]>();
  for (const ch of p.snap.channels) {
    const list = children.get(ch.parent) ?? [];
    list.push(ch);
    children.set(ch.parent, list);
  }
  const clientsIn = new Map<number, ClientInfo[]>();
  for (const c of p.snap.clients) {
    const list = clientsIn.get(c.channel) ?? [];
    list.push(c);
    clientsIn.set(c.channel, list);
  }

  const renderChannel = (ch: ChannelInfo, depth: number) => {
    const clients = (clientsIn.get(ch.id) ?? []).sort((a, b) => a.nickname.localeCompare(b.nickname));
    const subs = (children.get(ch.id) ?? []).sort(byOrder);
    const spacer = parseSpacer(ch.name);
    return (
      <li key={ch.id}>
        <div
          className={`row channel${spacer ? " spacer" : ""}${isSelected("channel", ch.id) ? " selected" : ""}${
            drop?.id === ch.id ? ` drop-${drop.zone}` : ""
          }`}
          draggable={permsIn(p.snap, ch.id).edit_channel}
          onDragStart={(e) => {
            e.dataTransfer.setData("text/channel", String(ch.id));
            e.dataTransfer.effectAllowed = "move";
          }}
          onDragLeave={() => setDrop((d) => (d?.id === ch.id ? null : d))}
          onDragEnd={() => setDrop(null)}
          style={{ paddingLeft: 8 + depth * 16 }}
          title={[ch.topic, codecLabel(ch.codec)].filter(Boolean).join("\n")}
          onClick={() => p.onSelect({ kind: "channel", id: ch.id })}
          onDoubleClick={() => p.onJoin(ch)}
          onContextMenu={(e) => {
            e.preventDefault();
            e.stopPropagation();
            p.onSelect({ kind: "channel", id: ch.id });
            p.onChannelMenu(ch, e.clientX, e.clientY);
          }}
          onDragOver={(e) => {
            e.preventDefault();
            if (draggingChannel(e)) setDrop({ id: ch.id, zone: zoneAt(e) });
          }}
          onDrop={(e) => {
            e.preventDefault();
            setDrop(null);
            const moved = e.dataTransfer.getData("text/channel");
            if (moved) {
              p.onMoveChannel(Number(moved), ch, zoneAt(e));
              return;
            }
            const id = Number(e.dataTransfer.getData("text/client"));
            const c = p.snap.clients.find((x) => x.id === id);
            if (c && c.channel !== ch.id) p.onMove(c, ch);
          }}
        >
          {spacer ? (
            <>
              <SpacerLine align={spacer.align} text={spacer.text} style={ch.style} />
              {ch.has_password && <StatusIcon name="lock" title="Passwortgeschützt" tone="muted" />}
            </>
          ) : (
            <>
              <span className="icon" style={{ color: cssColor(ch.style.color) }}>
                <IconView
                  icon={ch.icon}
                  fallback={ch.has_password ? "lock" : ch.codec.kind === "Music" ? "music" : "channel"}
                />
              </span>
              <span className="name">{ch.name}</span>
              <span className="grow" />
              {ch.has_password && ch.icon !== "Default" && (
                <StatusIcon name="lock" title="Passwortgeschützt" tone="muted" />
              )}
            </>
          )}
          {ch.needed_talk_power === SILENT_CHANNEL ? (
            <StatusIcon name="noTalk" title="Stiller Kanal: hier spricht niemand" tone="muted" />
          ) : (
            ch.needed_talk_power > 0 && (
              <StatusIcon name="talker" title={`Moderiert: Sprechkraft ${ch.needed_talk_power} nötig`} tone="warn" />
            )
          )}
          {ch.lifetime === "Temporary" && (
            <StatusIcon name="hourglass" title="Temporär: verschwindet, sobald niemand mehr drin ist" tone="muted" />
          )}
          {ch.lifetime === "SemiPermanent" && (
            <StatusIcon name="clock" title="Besteht bis zum Neustart des Servers" tone="muted" />
          )}
          {ch.access.join !== null && <StatusIcon name="shieldSmall" title="Nur für bestimmte Gruppen" tone="muted" />}
          {ch.id === p.snap.default_channel && <StatusIcon name="star" title="Standardkanal für neue Nutzer" tone="warn" />}
          {!spacer && clients.length > 0 && <span className="count">{clients.length}</span>}
        </div>
        {clients.length > 0 && (
          <ul>
            {clients.map((c) => (
              <li key={c.id}>
                <div
                  className={`row client${c.id === p.snap.my_id ? " me" : ""}${isSelected("client", c.id) ? " selected" : ""}`}
                  style={{ paddingLeft: 24 + depth * 16 }}
                  draggable={c.id === p.snap.my_id || p.snap.perms.move_clients}
                  onDragStart={(e) => e.dataTransfer.setData("text/client", String(c.id))}
                  onContextMenu={(e) => {
                    e.preventDefault();
                    e.stopPropagation();
                    p.onClientMenu(c, e.clientX, e.clientY);
                  }}
                  onClick={() => p.onSelect({ kind: "client", id: c.id })}
                  onDoubleClick={() => p.onClientOpen(c)}
                >
                  <span className={`voice${p.speaking.has(c.id) ? " talking" : ""}`} />
                  <AvatarView id={c.avatar} name={c.nickname} />
                  <span className={c.away !== null ? "name away" : "name"} title={c.away ? `Abwesend: ${c.away}` : undefined}>
                    {c.nickname}
                  </span>
                  {c.status && <span className="client-status">{c.status}</span>}
                  {c.talk_request !== null && (
                    <StatusIcon
                      name="hand"
                      title={c.talk_request ? `Bittet ums Wort: ${c.talk_request}` : "Bittet ums Wort"}
                      tone="warn"
                    />
                  )}
                  {c.talker && ch.needed_talk_power !== SILENT_CHANNEL && (
                    <StatusIcon name="talker" title="Hat Sprecherlaubnis" />
                  )}
                  {ch.needed_talk_power !== SILENT_CHANNEL &&
                    !c.talker &&
                    !p.groupFull(c.group) &&
                    p.groupTalkPower(c.group) < ch.needed_talk_power && (
                      <StatusIcon name="noTalk" title="Zu wenig Sprechkraft für diesen Kanal" tone="muted" />
                    )}
                  {c.away !== null && <StatusIcon name="away" title={c.away ? `Abwesend: ${c.away}` : "Abwesend"} tone="muted" />}
                  {p.localMutes.includes(c.uid) && <StatusIcon name="localMute" title="Von dir lokal stummgeschaltet" tone="muted" />}
                  {c.muted && <StatusIcon name="micOff" title="Mikrofon aus" tone="danger" />}
                  {c.deafened && <StatusIcon name="soundOff" title="Ton aus" tone="danger" />}
                  <span className="badges">
                    {c.channel_group !== p.snap.default_channel_group && (
                      <GroupBadge group={p.snap.channel_groups?.find((g) => g.id === c.channel_group)} channel />
                    )}
                    <GroupBadge group={p.snap.groups.find((g) => g.id === c.group)} />
                  </span>
                </div>
              </li>
            ))}
          </ul>
        )}
        {subs.length > 0 && <ul>{subs.map((s) => renderChannel(s, depth + 1))}</ul>}
      </li>
    );
  };

  return (
    <div
      className="tree"
      onContextMenu={(e) => {
        // Rows have their own menus and stop the event.
        e.preventDefault();
        p.onEmptyMenu(e.clientX, e.clientY);
      }}
    >
      <div
        className={`row server${drop?.id === "server" ? " drop-into" : ""}${p.selected?.kind === "server" ? " selected" : ""}`}
        onClick={() => p.onSelect({ kind: "server" })}
        onDragOver={(e) => {
          if (!draggingChannel(e)) return;
          e.preventDefault();
          setDrop({ id: "server", zone: "into" });
        }}
        onDragLeave={() => setDrop((d) => (d?.id === "server" ? null : d))}
        onDrop={(e) => {
          const moved = e.dataTransfer.getData("text/channel");
          setDrop(null);
          if (!moved) return;
          e.preventDefault();
          p.onMoveChannel(Number(moved), null, "into");
        }}
        title={p.snap.description || undefined}
        onContextMenu={(e) => {
          e.preventDefault();
          e.stopPropagation();
          p.onServerMenu(e.clientX, e.clientY);
        }}
      >
        <span className="icon">
          <IconView icon={p.snap.server_icon} fallback="server" />
        </span>
        <span className="name">{p.snap.server_name}</span>
        {p.snap.has_password && <StatusIcon name="lock" title="Privater Server" tone="muted" />}
      </div>
      <ul>{(children.get(null) ?? []).sort(byOrder).map((ch) => renderChannel(ch, 0))}</ul>
    </div>
  );
}

/** The group's icon (its name as tooltip), or the name if it has no icon. */
function GroupBadge({ group, channel }: { group: GroupView | undefined; channel?: boolean }) {
  if (!group) return null;
  const title = channel ? `${group.name} (in diesem Kanal)` : group.name;
  if (group.icon === "Default") return <span className="group" title={title}>{group.name}</span>;
  return (
    <span className={channel ? "group group-icon channel-group" : "group group-icon"} title={title} aria-label={title}>
      <IconView icon={group.icon} fallback="team" size={14} />
    </span>
  );
}
