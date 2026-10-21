// Group and privilege key management.
import { useEffect, useState, type MouseEvent } from "react";
import {
  CHANNEL_SCOPED,
  parseSpacer,
  permsIn,
  PERMISSIONS,
  type ChannelGroupMember,
  permissionBits,
  type ClientMsg,
  type GroupMember,
  type GroupView,
  type Icon,
  type PrivilegeKeyInfo,
  type Snapshot,
} from "./api";
import { IconPicker, IconView } from "./icons";
import { ChannelMembers } from "./ChannelMembers";
import { Modal } from "./Dialogs";
import { CopyButton } from "./CopyButton";

const date = (secs: number) =>
  secs ? new Date(secs * 1000).toLocaleDateString([], { dateStyle: "short" }) : "–";

type GroupsTabKey = "server" | "channelGroups" | "channelRights";

export function GroupsDialog(p: {
  snap: Snapshot;
  /** Members of the selected group, as last reported; null while loading. */
  members: { group: number; list: GroupMember[] } | null;
  /** Channel group assignments of the selected channel. */
  channelMembers: { channel: number; list: ChannelGroupMember[] } | null;
  onSend: (msg: ClientMsg) => void;
  onClose: () => void;
  initialTab?: GroupsTabKey;
}) {
  const canServer = p.snap.perms.manage_groups || p.snap.perms.assign_groups;
  const canChannelGroups = p.snap.perms.manage_groups;
  const rightsChannels = p.snap.channels.filter((c) => {
    const here = permsIn(p.snap, c.id);
    return here.assign_channel_groups || here.edit_channel;
  });
  const tabs: [GroupsTabKey, string][] = [
    ...(canServer ? [["server", "Servergruppen"] as [GroupsTabKey, string]] : []),
    ...(canChannelGroups ? [["channelGroups", "Kanalgruppen"] as [GroupsTabKey, string]] : []),
    ...(rightsChannels.length > 0 ? [["channelRights", "Kanalrechte"] as [GroupsTabKey, string]] : []),
  ];
  const [tab, setTab] = useState<GroupsTabKey>(p.initialTab ?? tabs[0]?.[0] ?? "server");
  return (
    <Modal title="Gruppen & Rechte" onClose={p.onClose} wide>
      {tabs.length > 1 && (
        <div className="tabs inline">
          {tabs.map(([key, label]) => (
            <button key={key} className={tab === key ? "tab active" : "tab"} onClick={() => setTab(key)}>
              {label}
            </button>
          ))}
        </div>
      )}
      {tab === "server" && <GroupsTab snap={p.snap} members={p.members} onSend={p.onSend} />}
      {tab === "channelGroups" && <ChannelGroupsTab snap={p.snap} onSend={p.onSend} />}
      {tab === "channelRights" && (
        <ChannelRightsTab snap={p.snap} channels={rightsChannels.map((c) => c.id)} members={p.channelMembers} onSend={p.onSend} />
      )}
      <div className="actions">
        <span className="grow" />
        <button className="primary" onClick={p.onClose}>
          Schließen
        </button>
      </div>
    </Modal>
  );
}

/** Channels on the left (as a tree), who has which channel group in the
 * selected one on the right — offline people included. */
function ChannelRightsTab(p: {
  snap: Snapshot;
  /** Channels whose rights we may see. */
  channels: number[];
  members: { channel: number; list: ChannelGroupMember[] } | null;
  onSend: (msg: ClientMsg) => void;
}) {
  const [selected, setSelected] = useState<number | null>(p.channels[0] ?? null);
  useEffect(() => {
    if (selected !== null) p.onSend({ ListChannelGroupMembers: { channel: selected } });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selected]);

  // Depth-first order with indentation, like the channel tree.
  const rows: { id: number; name: string; depth: number }[] = [];
  const visit = (parent: number | null, depth: number) => {
    p.snap.channels
      .filter((c) => c.parent === parent)
      .sort((a, b) => a.order - b.order || a.name.localeCompare(b.name))
      .forEach((c) => {
        const spacer = parseSpacer(c.name);
        const name = !spacer
          ? c.name
          : spacer.align === "repeat"
            ? "(Trennlinie)"
            : spacer.text.trim() || "(Trenner)";
        rows.push({ id: c.id, name, depth });
        visit(c.id, depth + 1);
      });
  };
  visit(null, 0);

  return (
    <div className="groups">
      <ul className="group-list channel-rights-list">
        {rows.map((r) => {
          const allowed = p.channels.includes(r.id);
          return (
            <li key={r.id}>
              <button
                className={selected === r.id ? "selected" : undefined}
                style={{ paddingLeft: 8 + r.depth * 14 }}
                disabled={!allowed}
                title={allowed ? undefined : "Hier darfst du keine Kanalrechte sehen"}
                onClick={() => setSelected(r.id)}
              >
                {r.name}
              </button>
            </li>
          );
        })}
      </ul>
      {selected !== null ? (
        <ChannelMembers
          snap={p.snap}
          channel={selected}
          members={p.members?.channel === selected ? p.members.list : null}
          onSend={p.onSend}
        />
      ) : (
        <p className="hint">Kanal links auswählen.</p>
      )}
    </div>
  );
}

/** Channel group definitions (who gets them is decided per channel). */
function ChannelGroupsTab(p: { snap: Snapshot; onSend: (msg: ClientMsg) => void }) {
  const groups = p.snap.channel_groups;
  const [selected, setSelected] = useState<number | "new">(groups[0]?.id ?? "new");
  const group = selected === "new" ? null : groups.find((g) => g.id === selected) ?? null;
  const myGroup = p.snap.groups.find((g) => g.id === p.snap.clients.find((c) => c.id === p.snap.my_id)?.group);
  const mine = new Set(myGroup?.full || p.snap.instance_admin ? CHANNEL_SCOPED : (myGroup?.permissions ?? []));
  const myTalkPower = p.snap.instance_admin || myGroup?.full ? 10000 : (myGroup?.talk_power ?? 0);
  return (
    <>
      <p className="hint">
        Kanalgruppen geben Rechte nur in einem Kanal und seinen Unterkanälen. Wer einen Kanal anlegt, wird dort
        Kanal-Admin. Wer sie wo hat, steht unter „Kanalrechte“.
      </p>
      <div className="groups">
        <ul className="group-list">
          {groups.map((g) => (
            <li key={g.id}>
              <button className={selected === g.id ? "selected" : undefined} onClick={() => setSelected(g.id)}>
                {g.icon !== "Default" && (
                  <span className="group-list-icon">
                    <IconView icon={g.icon} fallback="team" size={14} />
                  </span>
                )}
                {g.name}
                {g.id === p.snap.default_channel_group && <span className="hint"> (Standard)</span>}
              </button>
            </li>
          ))}
          <li>
            <button className={selected === "new" ? "selected" : undefined} onClick={() => setSelected("new")}>
              + Neue Kanalgruppe
            </button>
          </li>
        </ul>
        <GroupEditor
          key={`cg-${selected}`}
          channel
          group={group}
          mine={mine}
          canManage={p.snap.perms.manage_groups}
          isDefault={group?.id === p.snap.default_channel_group}
          myTalkPower={myTalkPower}
          onSend={(msg) => {
            p.onSend(msg);
            if (selected === "new") setSelected(groups[0]?.id ?? "new");
          }}
        />
      </div>
    </>
  );
}

export function KeysDialog(p: {
  snap: Snapshot;
  keys: PrivilegeKeyInfo[] | null;
  createdKey: string | null;
  onSend: (msg: ClientMsg) => void;
  onClose: () => void;
}) {
  return (
    <Modal title="Berechtigungsschlüssel" onClose={p.onClose} wide>
      <KeysTab snap={p.snap} keys={p.keys} createdKey={p.createdKey} onSend={p.onSend} />
      <div className="actions">
        <button className="primary" onClick={p.onClose}>
          Schließen
        </button>
      </div>
    </Modal>
  );
}

function GroupsTab({
  snap,
  members,
  onSend,
}: {
  snap: Snapshot;
  members: { group: number; list: GroupMember[] } | null;
  onSend: (msg: ClientMsg) => void;
}) {
  const [selected, setSelected] = useState<number | "new">(snap.groups[0]?.id ?? "new");
  const group = selected === "new" ? null : snap.groups.find((g) => g.id === selected) ?? null;
  const myGroup = snap.groups.find((g) => g.id === snap.clients.find((c) => c.id === snap.my_id)?.group);
  const mine = new Set(myGroup?.permissions ?? []);
  const myTalkPower = snap.instance_admin || myGroup?.full ? 10000 : (myGroup?.talk_power ?? 0);
  const canManage = snap.perms.manage_groups;

  // Members change when people join, leave or move between groups.
  const membership = snap.clients.map((c) => `${c.uid}:${c.group}`).join(",");
  useEffect(() => {
    if (typeof selected === "number") onSend({ ListGroupMembers: { group: selected } });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selected, membership]);

  return (
    <div className="groups three">
      <ul className="group-list">
        {snap.groups.map((g) => (
          <li key={g.id}>
            <button className={selected === g.id ? "selected" : undefined} onClick={() => setSelected(g.id)}>
              {g.icon !== "Default" && (
                <span className="group-list-icon">
                  <IconView icon={g.icon} fallback="team" size={14} />
                </span>
              )}
              {g.name}
              {!g.editable && <span className="hint"> 🔒</span>}
            </button>
          </li>
        ))}
        {canManage && (
          <li>
            <button className={selected === "new" ? "selected" : undefined} onClick={() => setSelected("new")}>
              + Neue Gruppe
            </button>
          </li>
        )}
      </ul>
      <GroupEditor
        key={`editor-${selected}`}
        group={group}
        mine={mine}
        canManage={canManage}
        isDefault={group?.id === 3}
        myTalkPower={myTalkPower}
        onSend={(msg) => {
          onSend(msg);
          if (selected === "new") setSelected(snap.groups[0]?.id ?? "new");
        }}
      />
      {group ? (
        <MemberList
          key={`members-${group.id}`}
          group={group}
          snap={snap}
          isDefault={group.id === 3}
          members={members?.group === group.id ? members.list : null}
          onSet={(uids, target) => {
            for (const uid of uids) onSend({ SetUserGroup: { uid, group: target } });
            onSend({ ListGroupMembers: { group: group.id } });
          }}
        />
      ) : (
        <div className="members" />
      )}
    </div>
  );
}

/** Members of a group: select one or more (Ctrl/Shift for several), then − to
 * take them out, or + to add people who are online. */
function MemberList(p: {
  group: GroupView;
  snap: Snapshot;
  isDefault: boolean;
  members: GroupMember[] | null;
  onSet: (uids: string[], group: number) => void;
}) {
  const [chosen, setChosen] = useState<Set<string>>(new Set());
  const [last, setLast] = useState<number | null>(null);
  const [adding, setAdding] = useState(false);
  const [toAdd, setToAdd] = useState<Set<string>>(new Set());
  const myUid = p.snap.clients.find((c) => c.id === p.snap.my_id)?.uid ?? "";
  const canChange = p.snap.perms.assign_groups && p.group.assignable && !p.isDefault;
  const list = p.members ?? [];

  const click = (i: number, uid: string, e: MouseEvent) => {
    if (e.shiftKey && last !== null) {
      const [a, b] = [Math.min(last, i), Math.max(last, i)];
      setChosen(new Set(list.slice(a, b + 1).map((m) => m.uid)));
    } else if (e.ctrlKey || e.metaKey) {
      const next = new Set(chosen);
      if (next.has(uid)) next.delete(uid);
      else next.add(uid);
      setChosen(next);
      setLast(i);
    } else {
      setChosen(new Set([uid]));
      setLast(i);
    }
  };

  // People online who could join this group (one entry per identity).
  const candidates = [...new Map(p.snap.clients.map((c) => [c.uid, c])).values()]
    .filter((c) => c.group !== p.group.id && c.uid !== myUid)
    .sort((a, b) => a.nickname.localeCompare(b.nickname));
  const removable = [...chosen].filter((uid) => uid !== myUid);

  return (
    <div className="members">
      <h3>Mitglieder{p.members ? ` (${list.length})` : ""}</h3>
      {p.isDefault && <p className="hint">Alle ohne andere Gruppe; hier nur die gerade Verbundenen.</p>}
      <ul className="member-list" role="listbox" aria-multiselectable>
        {p.members === null ? (
          <li className="hint">Lade …</li>
        ) : list.length === 0 ? (
          <li className="hint">Niemand ist in dieser Gruppe.</li>
        ) : (
          list.map((m, i) => (
            <li
              key={m.uid}
              role="option"
              aria-selected={chosen.has(m.uid)}
              className={chosen.has(m.uid) ? "chosen" : undefined}
              title={m.uid}
              onClick={(e) => click(i, m.uid, e)}
            >
              <span className={m.online ? "dot online" : "dot"} title={m.online ? "Verbunden" : "Nicht verbunden"} />
              <span className="member-name">{m.nickname || "–"}</span>
            </li>
          ))
        )}
      </ul>
      {canChange && (
        <div className="member-buttons">
          <button className="small" title="Online-Nutzer hinzufügen" onClick={() => setAdding(!adding)}>
            +
          </button>
          <button
            className="small"
            title="Ausgewählte aus der Gruppe nehmen (zurück in die Standardgruppe)"
            disabled={removable.length === 0}
            onClick={() => {
              p.onSet(removable, 3);
              setChosen(new Set());
            }}
          >
            −
          </button>
          <span className="hint">{chosen.size > 0 ? `${chosen.size} ausgewählt` : "Strg/Shift: mehrere"}</span>
        </div>
      )}
      {adding && canChange && (
        <div className="member-add">
          {candidates.length === 0 ? (
            <p className="hint">Niemand online, der hinzugefügt werden kann.</p>
          ) : (
            <ul className="member-list">
              {candidates.map((c) => (
                <li key={c.uid}>
                  <label className="check">
                    <input
                      type="checkbox"
                      checked={toAdd.has(c.uid)}
                      onChange={(e) => {
                        const next = new Set(toAdd);
                        if (e.target.checked) next.add(c.uid);
                        else next.delete(c.uid);
                        setToAdd(next);
                      }}
                    />
                    {c.nickname}
                  </label>
                </li>
              ))}
            </ul>
          )}
          <div className="member-buttons">
            <button
              className="small primary"
              disabled={toAdd.size === 0}
              onClick={() => {
                p.onSet([...toAdd], p.group.id);
                setToAdd(new Set());
                setAdding(false);
              }}
            >
              Hinzufügen
            </button>
            <button className="small" onClick={() => setAdding(false)}>
              Abbrechen
            </button>
          </div>
        </div>
      )}
    </div>
  );
}

function GroupEditor(p: {
  group: GroupView | null;
  mine: Set<string>;
  canManage: boolean;
  isDefault: boolean;
  myTalkPower: number;
  /** A channel group: only channel rights, its own messages. */
  channel?: boolean;
  onSend: (msg: ClientMsg) => void;
}) {
  const [name, setName] = useState(p.group?.name ?? "");
  const [talkPower, setTalkPower] = useState(p.group?.talk_power ?? 0);
  const [icon, setIcon] = useState<Icon>(p.group?.icon ?? "Default");
  const [perms, setPerms] = useState<Set<string>>(new Set(p.group?.permissions ?? ["talk", "send_text"]));
  const editable = p.canManage && (p.group ? p.group.editable : true);
  /** Admin group: name, icon and talk power only; its rights are fixed. */
  const fixedRights = !p.channel && !!p.group?.full;
  const permissionList = p.channel ? PERMISSIONS.filter((x) => CHANNEL_SCOPED.includes(x.name)) : PERMISSIONS;
  const toggle = (perm: string) => {
    const next = new Set(perms);
    if (next.has(perm)) next.delete(perm);
    else next.add(perm);
    setPerms(next);
  };
  const save = () => {
    const permissions = permissionBits([...perms]);
    if (p.channel) {
      const fields = {
        name: p.group && name === p.group.name ? null : name,
        permissions,
        talk_power: p.group && talkPower === p.group.talk_power ? null : talkPower,
        icon: p.group && JSON.stringify(icon) === JSON.stringify(p.group.icon) ? null : icon,
      };
      p.onSend(
        p.group
          ? { EditChannelGroup: { group: p.group.id, ...fields } }
          : { CreateChannelGroup: { name, permissions, talk_power: talkPower, icon } },
      );
      return;
    }
    if (p.group) {
      p.onSend({
        EditGroup: {
          group: p.group.id,
          name: name !== p.group.name ? name : null,
          permissions: fixedRights ? null : permissions,
          talk_power: talkPower !== p.group.talk_power ? talkPower : null,
          icon: JSON.stringify(icon) !== JSON.stringify(p.group.icon) ? icon : null,
        },
      });
    } else {
      p.onSend({ CreateGroup: { name, permissions, talk_power: talkPower, icon } });
    }
  };
  return (
    <div className="group-editor">
      {fixedRights && editable && <p className="hint">Die Rechte der Admin-Gruppe sind fest; Name, Icon und Sprechkraft lassen sich ändern.</p>}
      {!editable && p.canManage && (
        <p className="hint">Diese Gruppe hat so viele Rechte wie du oder mehr und kann von dir nicht geändert werden.</p>
      )}
      <label>
        Name
        <input value={name} maxLength={32} disabled={!editable} onChange={(e) => setName(e.target.value)} />
      </label>
      <label>
        Sprechkraft (höchstens {p.myTalkPower})
        <input
          type="number"
          min={0}
          max={p.myTalkPower}
          value={talkPower}
          disabled={!editable}
          onChange={(e) => setTalkPower(Math.max(0, Math.min(p.myTalkPower, Math.round(Number(e.target.value) || 0))))}
        />
      </label>
      {editable && (
        <fieldset>
          <legend>Icon (steht hinter dem Namen der Mitglieder; ohne Icon der Gruppenname)</legend>
          <IconPicker value={icon} fallback="team" onChange={setIcon} />
        </fieldset>
      )}
      <div className="perm-grid">
        {permissionList.map((perm) => (
          <label key={perm.name} className="check" title={perm.description}>
            <input
              type="checkbox"
              checked={perms.has(perm.name)}
              // You can only grant what you have yourself.
              disabled={!editable || fixedRights || !p.mine.has(perm.name)}
              onChange={() => toggle(perm.name)}
            />
            {perm.label}
          </label>
        ))}
      </div>
      {editable && (
        <div className="group-actions">
          {p.group && !p.isDefault && !fixedRights && (
            <button
              className="danger"
              onClick={() =>
                p.onSend(p.channel ? { DeleteChannelGroup: { group: p.group!.id } } : { DeleteGroup: { group: p.group!.id } })
              }
            >
              Gruppe löschen
            </button>
          )}
          <span className="grow" />
          <button className="primary" disabled={!name.trim()} onClick={save}>
            {p.group ? "Speichern" : "Gruppe anlegen"}
          </button>
        </div>
      )}
    </div>
  );
}

function KeysTab(p: {
  snap: Snapshot;
  keys: PrivilegeKeyInfo[] | null;
  createdKey: string | null;
  onSend: (msg: ClientMsg) => void;
}) {
  const choices = p.snap.groups.filter((g) => g.assignable && g.id !== 3);
  const [group, setGroup] = useState<number>(choices[0]?.id ?? 0);
  const [description, setDescription] = useState("");
  const groupName = (id: number) => p.snap.groups.find((g) => g.id === id)?.name ?? `#${id}`;

  return (
    <div className="keys">
      <p className="hint">
        Wer einen Schlüssel unter „Schlüssel einlösen“ eingibt, kommt in die gewählte Gruppe. Jeder Schlüssel gilt nur
        einmal.
      </p>
      <div className="key-create">
        <select value={group} onChange={(e) => setGroup(Number(e.target.value))}>
          {choices.map((g) => (
            <option key={g.id} value={g.id}>
              {g.name}
            </option>
          ))}
        </select>
        <input
          placeholder="Beschreibung, z. B. „für Max“"
          maxLength={64}
          value={description}
          onChange={(e) => setDescription(e.target.value)}
        />
        <button
          className="primary"
          disabled={!group}
          onClick={() => {
            p.onSend({ CreatePrivilegeKey: { group, description } });
            setDescription("");
          }}
        >
          Erzeugen
        </button>
      </div>
      {p.createdKey && (
        <div className="created-key">
          <span className="mono">{p.createdKey}</span>
          <CopyButton text={p.createdKey} />
        </div>
      )}
      {p.keys === null ? (
        <p className="hint">Lade …</p>
      ) : p.keys.length === 0 ? (
        <p className="hint">Keine offenen Schlüssel.</p>
      ) : (
        <table className="bans">
          <thead>
            <tr>
              <th>Gruppe</th>
              <th>Beschreibung</th>
              <th>Von</th>
              <th>Erstellt</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {p.keys.map((k) => (
              <tr key={k.key}>
                <td>{groupName(k.group)}</td>
                <td>{k.description || "–"}</td>
                <td>{k.created_by || "–"}</td>
                <td>{date(k.created_at)}</td>
                <td>
                  <button className="small" onClick={() => p.onSend({ DeletePrivilegeKey: { key: k.key } })}>
                    Widerrufen
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}
