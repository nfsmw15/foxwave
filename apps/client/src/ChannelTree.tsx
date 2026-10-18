import { codecLabel, parseSpacer } from "./api";
import { SpacerLine } from "./Dialogs";
import { IconView } from "./icons";
import type { ChannelInfo, ClientInfo, Snapshot } from "./api";

interface Props {
  snap: Snapshot;
  speaking: Set<number>;
  selected: number | null;
  onSelect: (id: number) => void;
  onJoin: (ch: ChannelInfo) => void;
  onChannelMenu: (ch: ChannelInfo, x: number, y: number) => void;
  onClientMenu: (c: ClientInfo, x: number, y: number) => void;
  onServerMenu: (x: number, y: number) => void;
  onMove: (c: ClientInfo, ch: ChannelInfo) => void;
  groupName: (id: number) => string;
  /** uids muted locally by us */
  localMutes: string[];
}

const byOrder = (a: ChannelInfo, b: ChannelInfo) => a.order - b.order || a.name.localeCompare(b.name);

export function ChannelTree(p: Props) {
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
    if (spacer) {
      return (
        <li key={ch.id}>
          <div
            className={`row spacer${p.selected === ch.id ? " selected" : ""}`}
            style={{ paddingLeft: 8 + depth * 16 }}
            onClick={() => p.onSelect(ch.id)}
            onContextMenu={(e) => {
              e.preventDefault();
              e.stopPropagation();
              p.onSelect(ch.id);
              p.onChannelMenu(ch, e.clientX, e.clientY);
            }}
          >
            <SpacerLine align={spacer.align} text={spacer.text} />
          </div>
          {subs.length > 0 && <ul>{subs.map((s) => renderChannel(s, depth + 1))}</ul>}
        </li>
      );
    }
    return (
      <li key={ch.id}>
        <div
          className={`row channel${p.selected === ch.id ? " selected" : ""}`}
          style={{ paddingLeft: 8 + depth * 16 }}
          title={[ch.topic, codecLabel(ch.codec)].filter(Boolean).join("\n")}
          onClick={() => p.onSelect(ch.id)}
          onDoubleClick={() => p.onJoin(ch)}
          onContextMenu={(e) => {
            e.preventDefault();
            e.stopPropagation();
            p.onSelect(ch.id);
            p.onChannelMenu(ch, e.clientX, e.clientY);
          }}
          onDragOver={(e) => e.preventDefault()}
          onDrop={(e) => {
            e.preventDefault();
            const id = Number(e.dataTransfer.getData("text/client"));
            const c = p.snap.clients.find((x) => x.id === id);
            if (c && c.channel !== ch.id) p.onMove(c, ch);
          }}
        >
          <span className="icon">
            <IconView
              icon={ch.icon}
              fallback={ch.has_password ? "lock" : ch.codec.kind === "Music" ? "music" : "channel"}
            />
          </span>
          {ch.has_password && ch.icon !== "Default" && (
            <span className="badge" title="Passwortgeschützt">🔒</span>
          )}
          <span className="name">{ch.name}</span>
          {ch.id === p.snap.default_channel && <span className="badge" title="Standardkanal für neue Nutzer">★</span>}
          {ch.topic && <span className="topic">{ch.topic}</span>}
        </div>
        {clients.length > 0 && (
          <ul>
            {clients.map((c) => (
              <li key={c.id}>
                <div
                  className={`row client${c.id === p.snap.my_id ? " me" : ""}`}
                  style={{ paddingLeft: 24 + depth * 16 }}
                  draggable={c.id === p.snap.my_id || p.snap.perms.move_clients}
                  onDragStart={(e) => e.dataTransfer.setData("text/client", String(c.id))}
                  onContextMenu={(e) => {
                    e.preventDefault();
                    e.stopPropagation();
                    p.onClientMenu(c, e.clientX, e.clientY);
                  }}
                >
                  <span className={`voice${p.speaking.has(c.id) ? " talking" : ""}`} />
                  <span className={c.away !== null ? "name away" : "name"} title={c.away ? `Abwesend: ${c.away}` : undefined}>
                    {c.nickname}
                  </span>
                  {c.away !== null && <span className="badge" title={c.away || "Abwesend"}>🌙</span>}
                  {p.localMutes.includes(c.uid) && <span className="badge" title="Von dir lokal stummgeschaltet">🔕</span>}
                  {c.muted && <span className="badge" title="Mikrofon aus">🎙̸</span>}
                  {c.deafened && <span className="badge" title="Ton aus">🔇</span>}
                  <span className="group">{p.groupName(c.group)}</span>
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
    <div className="tree">
      <div
        className="row server"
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
        {p.snap.has_password && <span className="badge" title="Privater Server">🔒</span>}
      </div>
      <ul>{(children.get(null) ?? []).sort(byOrder).map((ch) => renderChannel(ch, 0))}</ul>
    </div>
  );
}
