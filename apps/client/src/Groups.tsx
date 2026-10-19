// Group and privilege key management.
import { useEffect, useState } from "react";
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
    <div className="groups">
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
      <div className="group-main">
        <GroupEditor
          key={selected}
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
        {group && (
          <MemberList
            group={group}
            isDefault={group.id === 3}
            myUid={snap.clients.find((c) => c.id === snap.my_id)?.uid ?? ""}
            canAssign={snap.perms.assign_groups}
            members={members?.group === group.id ? members.list : null}
            onRemove={(uid) => {
              onSend({ SetUserGroup: { uid, group: 3 } });
              onSend({ ListGroupMembers: { group: group.id } });
            }}
          />
        )}
      </div>
    </div>
  );
}

function MemberList(p: {
  group: GroupView;
  isDefault: boolean;
  myUid: string;
  canAssign: boolean;
  members: GroupMember[] | null;
  onRemove: (uid: string) => void;
}) {
  return (
    <div className="members">
      <h3>Mitglieder</h3>
      {p.isDefault && <p className="hint">Alle, die keiner anderen Gruppe angehören. Hier stehen nur die gerade Verbundenen.</p>}
      {p.members === null ? (
        <p className="hint">Lade …</p>
      ) : p.members.length === 0 ? (
        <p className="hint">Niemand ist in dieser Gruppe.</p>
      ) : (
        <ul className="member-list">
          {p.members.map((m) => (
            <li key={m.uid}>
              <span className={m.online ? "dot online" : "dot"} title={m.online ? "Verbunden" : "Nicht verbunden"} />
              <span className="member-name">{m.nickname || "–"}</span>
              <span className="mono member-uid" title={m.uid}>
                {m.uid.slice(0, 12)}…
              </span>
              {p.canAssign && !p.isDefault && p.group.assignable && m.uid !== p.myUid && (
                <button className="small" title="Zurück in die Standardgruppe" onClick={() => p.onRemove(m.uid)}>
                  Entfernen
                </button>
              )}
            </li>
          ))}
        </ul>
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
          permissions,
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
              disabled={!editable || !p.mine.has(perm.name)}
              onChange={() => toggle(perm.name)}
            />
            {perm.label}
          </label>
        ))}
      </div>
      {editable && (
        <div className="group-actions">
          {p.group && !p.isDefault && (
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
