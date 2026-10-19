// Group and privilege key management.
import { useEffect, useState, type MouseEvent } from "react";
import {
  PERMISSIONS,
  permissionBits,
  type ClientMsg,
  type GroupMember,
  type GroupView,
  type Icon,
  type PrivilegeKeyInfo,
  type Snapshot,
} from "./api";
import { IconPicker, IconView } from "./icons";
import { Modal } from "./Dialogs";
import { CopyButton } from "./CopyButton";

const date = (secs: number) =>
  secs ? new Date(secs * 1000).toLocaleDateString([], { dateStyle: "short" }) : "–";

export function GroupsDialog(p: {
  snap: Snapshot;
  /** Members of the selected group, as last reported; null while loading. */
  members: { group: number; list: GroupMember[] } | null;
  onSend: (msg: ClientMsg) => void;
  onClose: () => void;
}) {
  return (
    <Modal title="Gruppen & Rechte" onClose={p.onClose} wide>
      <GroupsTab snap={p.snap} members={p.members} onSend={p.onSend} />
      <div className="actions">
        <button className="primary" onClick={p.onClose}>
          Schließen
        </button>
      </div>
    </Modal>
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
  onSend: (msg: ClientMsg) => void;
}) {
  const [name, setName] = useState(p.group?.name ?? "");
  const [talkPower, setTalkPower] = useState(p.group?.talk_power ?? 0);
  const [icon, setIcon] = useState<Icon>(p.group?.icon ?? "Default");
  const [perms, setPerms] = useState<Set<string>>(new Set(p.group?.permissions ?? ["talk", "send_text"]));
  const editable = p.canManage && (p.group ? p.group.editable : true);
  /** Admin group: name, icon and talk power only; its rights are fixed. */
  const fixedRights = !!p.group?.full;
  const toggle = (perm: string) => {
    const next = new Set(perms);
    if (next.has(perm)) next.delete(perm);
    else next.add(perm);
    setPerms(next);
  };
  const save = () => {
    const permissions = permissionBits([...perms]);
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
        {PERMISSIONS.map((perm) => (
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
            <button className="danger" onClick={() => p.onSend({ DeleteGroup: { group: p.group!.id } })}>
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
