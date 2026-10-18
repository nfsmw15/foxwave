// Group and privilege key management.
import { useState } from "react";
import { PERMISSIONS, permissionBits, type ClientMsg, type GroupView, type PrivilegeKeyInfo, type Snapshot } from "./api";
import { Modal } from "./Dialogs";
import { CopyButton } from "./CopyButton";

const date = (secs: number) =>
  secs ? new Date(secs * 1000).toLocaleDateString([], { dateStyle: "short" }) : "–";

export function GroupsDialog(p: {
  snap: Snapshot;
  keys: PrivilegeKeyInfo[] | null;
  createdKey: string | null;
  onSend: (msg: ClientMsg) => void;
  onClose: () => void;
}) {
  const canManage = p.snap.perms.manage_groups;
  const canKeys = p.snap.perms.assign_groups;
  const [tab, setTab] = useState<"groups" | "keys">(canManage ? "groups" : "keys");

  return (
    <Modal title="Gruppen & Rechte" onClose={p.onClose} wide>
      <div className="tabs inline">
        {canManage && (
          <button className={tab === "groups" ? "tab active" : "tab"} onClick={() => setTab("groups")}>
            Gruppen
          </button>
        )}
        {canKeys && (
          <button className={tab === "keys" ? "tab active" : "tab"} onClick={() => setTab("keys")}>
            Berechtigungsschlüssel
          </button>
        )}
      </div>
      {tab === "groups" ? (
        <GroupsTab snap={p.snap} onSend={p.onSend} />
      ) : (
        <KeysTab snap={p.snap} keys={p.keys} createdKey={p.createdKey} onSend={p.onSend} />
      )}
      <div className="actions">
        <button className="primary" onClick={p.onClose}>
          Schließen
        </button>
      </div>
    </Modal>
  );
}

function GroupsTab({ snap, onSend }: { snap: Snapshot; onSend: (msg: ClientMsg) => void }) {
  const [selected, setSelected] = useState<number | "new">(snap.groups[0]?.id ?? "new");
  const group = selected === "new" ? null : snap.groups.find((g) => g.id === selected) ?? null;
  const myGroup = snap.groups.find((g) => g.id === snap.clients.find((c) => c.id === snap.my_id)?.group);
  const mine = new Set(myGroup?.permissions ?? []);
  const myTalkPower = snap.instance_admin || myGroup?.full ? 10000 : (myGroup?.talk_power ?? 0);

  return (
    <div className="groups">
      <ul className="group-list">
        {snap.groups.map((g) => (
          <li key={g.id}>
            <button className={selected === g.id ? "selected" : undefined} onClick={() => setSelected(g.id)}>
              {g.name}
              {!g.editable && <span className="hint"> 🔒</span>}
            </button>
          </li>
        ))}
        <li>
          <button className={selected === "new" ? "selected" : undefined} onClick={() => setSelected("new")}>
            + Neue Gruppe
          </button>
        </li>
      </ul>
      <GroupEditor
        key={selected}
        group={group}
        mine={mine}
        isDefault={group?.id === 3}
        myTalkPower={myTalkPower}
        onSend={(msg) => {
          onSend(msg);
          if (selected === "new") setSelected(snap.groups[0]?.id ?? "new");
        }}
      />
    </div>
  );
}

function GroupEditor(p: {
  group: GroupView | null;
  mine: Set<string>;
  isDefault: boolean;
  myTalkPower: number;
  onSend: (msg: ClientMsg) => void;
}) {
  const [name, setName] = useState(p.group?.name ?? "");
  const [talkPower, setTalkPower] = useState(p.group?.talk_power ?? 0);
  const [perms, setPerms] = useState<Set<string>>(new Set(p.group?.permissions ?? ["talk", "send_text"]));
  const editable = p.group ? p.group.editable : true;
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
        },
      });
    } else {
      p.onSend({ CreateGroup: { name, permissions, talk_power: talkPower } });
    }
  };
  return (
    <div className="group-editor">
      {!editable && (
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
      <div className="actions">
        {p.group && editable && !p.isDefault && (
          <button className="danger" onClick={() => p.onSend({ DeleteGroup: { group: p.group!.id } })}>
            Gruppe löschen
          </button>
        )}
        <span className="grow" />
        {editable && (
          <button className="primary" disabled={!name.trim()} onClick={save}>
            {p.group ? "Speichern" : "Gruppe anlegen"}
          </button>
        )}
      </div>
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
