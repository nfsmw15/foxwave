// Who has which channel group in a channel (assigned directly there).
import { permsIn, type ChannelGroupMember, type ClientMsg, type Snapshot } from "./api";

export function ChannelMembers(p: {
  snap: Snapshot;
  channel: number;
  members: ChannelGroupMember[] | null;
  onSend: (msg: ClientMsg) => void;
}) {
  const canAssign = permsIn(p.snap, p.channel).assign_channel_groups;
  const set = (uid: string, group: number) => {
    p.onSend({ SetChannelGroup: { channel: p.channel, uid, group } });
  };
  return (
    <fieldset>
      <legend>Kanalgruppen in diesem Kanal</legend>
      <p className="hint">
        Gilt auch für die Unterkanäle. Neue Leute bekommen ihre Kanalgruppe per Rechtsklick auf ihren Namen im
        Kanalbaum.
      </p>
      {p.members === null ? (
        <p className="hint">Lade …</p>
      ) : p.members.length === 0 ? (
        <p className="hint">Niemand hat hier eine besondere Kanalgruppe.</p>
      ) : (
        <ul className="member-list">
          {p.members.map((m) => (
            <li key={m.uid}>
              <span className={m.online ? "dot online" : "dot"} title={m.online ? "Verbunden" : "Nicht verbunden"} />
              <span className="member-name" title={m.uid}>
                {m.nickname || "–"}
              </span>
              {canAssign ? (
                <>
                  <select value={m.group} onChange={(e) => set(m.uid, Number(e.target.value))}>
                    {p.snap.channel_groups.map((g) => (
                      <option key={g.id} value={g.id}>
                        {g.name}
                      </option>
                    ))}
                  </select>
                  <button
                    className="small"
                    title="Zurück auf die Standard-Kanalgruppe"
                    onClick={() => set(m.uid, p.snap.default_channel_group)}
                  >
                    −
                  </button>
                </>
              ) : (
                <span className="hint">{p.snap.channel_groups.find((g) => g.id === m.group)?.name}</span>
              )}
            </li>
          ))}
        </ul>
      )}
    </fieldset>
  );
}
