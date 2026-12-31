// Instance administration: virtual servers, their quotas and instance settings.
import { useEffect, useState } from "react";
import type { ClientMsg, InstanceAdminInfo, InstanceSettings, VServerInfo, VServerQuota } from "./api";
import { CloseActions, Modal } from "./Dialogs";
import { CopyButton } from "./CopyButton";

const MIB = 1024 * 1024;

const DEFAULT_QUOTA: VServerQuota = {
  max_clients: 32,
  max_channels: 100,
  max_codec_quality: 10,
  custom_icons: true,
  server_password: true,
  rename: true,
  max_upload_bytes: 8 * MIB,
  file_storage_bytes: 256 * MIB,
  channel_files_bytes: 1024 * MIB,
  max_channel_file_bytes: 512 * MIB,
};

export function InstanceDialog(p: {
  vservers: VServerInfo[] | null;
  settings: InstanceSettings | null;
  createdKey: { id: number; key: string } | null;
  admins: InstanceAdminInfo[];
  /** A freshly created key to invite another instance admin. */
  instanceKey: string | null;
  myUid: string;
  /** Host part of the current address, to show full addresses. */
  host: string;
  onSend: (msg: ClientMsg) => void;
  onClose: () => void;
}) {
  const [selected, setSelected] = useState<number | "new">("new");
  const list = p.vservers ?? [];
  const current = selected === "new" ? null : list.find((v) => v.id === selected) ?? null;

  // Select a newly created server once the list contains it.
  useEffect(() => {
    if (p.createdKey && list.some((v) => v.id === p.createdKey!.id)) setSelected(p.createdKey.id);
  }, [p.createdKey, p.vservers]);

  return (
    <Modal title="Instanz verwalten" onClose={p.onClose} wide>
      {p.vservers === null ? (
        <p className="hint">Lade …</p>
      ) : (
        <div className="groups">
          <ul className="group-list">
            {list.map((v) => (
              <li key={v.id}>
                <button className={selected === v.id ? "selected" : undefined} onClick={() => setSelected(v.id)}>
                  {v.name}
                  <span className="hint">
                    {" "}
                    {v.online}/{v.quota.max_clients}
                    {!v.enabled && " · aus"}
                  </span>
                </button>
              </li>
            ))}
            <li>
              <button className={selected === "new" ? "selected" : undefined} onClick={() => setSelected("new")}>
                + Neuer VServer
              </button>
            </li>
          </ul>
          <VServerEditor
            key={selected}
            vserver={current}
            host={p.host}
            createdKey={p.createdKey && current && p.createdKey.id === current.id ? p.createdKey.key : null}
            onSend={p.onSend}
          />
        </div>
      )}
      {p.settings && <InstanceSettingsForm settings={p.settings} onSend={p.onSend} />}
      {p.vservers !== null && (
        <InstanceAdmins admins={p.admins} instanceKey={p.instanceKey} myUid={p.myUid} onSend={p.onSend} />
      )}
      <CloseActions onClose={p.onClose} />
    </Modal>
  );
}

function VServerEditor(p: {
  vserver: VServerInfo | null;
  host: string;
  createdKey: string | null;
  onSend: (msg: ClientMsg) => void;
}) {
  const v = p.vserver;
  const [slug, setSlug] = useState("");
  const [name, setName] = useState(v?.name ?? "");
  const [enabled, setEnabled] = useState(v?.enabled ?? true);
  const [quota, setQuota] = useState<VServerQuota>(v?.quota ?? DEFAULT_QUOTA);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const isDefault = v?.slug === "";
  const q = <K extends keyof VServerQuota>(k: K, value: VServerQuota[K]) => setQuota({ ...quota, [k]: value });
  const num = (k: "max_clients" | "max_channels" | "max_codec_quality", min: number, max: number) => (
    <input
      type="number"
      min={min}
      max={max}
      value={quota[k]}
      onChange={(e) => q(k, Math.max(min, Math.min(max, Number(e.target.value) || min)))}
    />
  );
  /** Byte quotas edited in MB. */
  const mib = (
    k: "max_upload_bytes" | "file_storage_bytes" | "channel_files_bytes" | "max_channel_file_bytes",
    max: number,
  ) => (
    <input
      type="number"
      min={0}
      max={max}
      value={Math.round(quota[k] / MIB)}
      onChange={(e) => q(k, Math.max(0, Math.min(max, Math.round(Number(e.target.value) || 0))) * MIB)}
    />
  );
  const address = v ? (v.slug ? `${p.host}/${v.slug}` : p.host) : slug ? `${p.host}/${slug}` : p.host + "/…";

  const save = () => {
    if (v) {
      p.onSend({
        UpdateVServer: {
          id: v.id,
          name: name !== v.name ? name : null,
          enabled: enabled !== v.enabled ? enabled : null,
          quota: JSON.stringify(quota) !== JSON.stringify(v.quota) ? quota : null,
        },
      });
    } else {
      p.onSend({ CreateVServer: { slug, name, quota } });
    }
  };

  return (
    <div className="group-editor">
      {v ? (
        <p className="hint">
          Adresse: <span className="mono">{address}</span>
          {isDefault && " (Standard-VServer)"}
        </p>
      ) : (
        <label>
          Adressname (a–z, 0–9, -)
          <input
            value={slug}
            maxLength={32}
            placeholder="z. B. gaming"
            onChange={(e) => setSlug(e.target.value.toLowerCase().replace(/[^a-z0-9-]/g, ""))}
          />
        </label>
      )}
      {!v && slug && (
        <p className="hint">
          Erreichbar unter <span className="mono">{address}</span>
        </p>
      )}
      <label>
        Name
        <input value={name} maxLength={64} onChange={(e) => setName(e.target.value)} />
      </label>
      {v && !isDefault && (
        <label className="check">
          <input type="checkbox" checked={enabled} onChange={(e) => setEnabled(e.target.checked)} />
          Aktiv (deaktivieren trennt alle Nutzer)
        </label>
      )}
      <fieldset>
        <legend>Kontingent und Rechte der VServer-Admins</legend>
        <div className="grid">
          <label>
            Maximale Nutzer
            {num("max_clients", 1, 512)}
          </label>
          <label>
            Maximale Kanäle
            {num("max_channels", 1, 300)}
          </label>
          <label>
            Höchste Audioqualität (0–10)
            {num("max_codec_quality", 0, 10)}
          </label>
          <label>
            Größte Datei im Chat (MB, 0 = aus)
            {mib("max_upload_bytes", 100)}
          </label>
          <label>
            Speicher für Dateien (MB)
            {mib("file_storage_bytes", 10240)}
          </label>
        </div>
        <p className="hint">Ist der Speicher voll, werden die ältesten geteilten Dateien gelöscht.</p>
        <div className="grid">
          <label>
            Dateiablage in Kanälen (MB, 0 = aus)
            {mib("channel_files_bytes", 16 * 1024 * 1024)}
          </label>
          <label>
            Größte Datei in Kanälen (MB)
            {mib("max_channel_file_bytes", 1024 * 1024)}
          </label>
        </div>
        <p className="hint">Dateien in Kanälen bleiben, bis jemand sie löscht; ist der Platz voll, geht nichts Neues mehr hinein.</p>
        <label className="check">
          <input type="checkbox" checked={quota.rename} onChange={(e) => q("rename", e.target.checked)} />
          Admins dürfen den Server umbenennen
        </label>
        <label className="check">
          <input
            type="checkbox"
            checked={quota.server_password}
            onChange={(e) => q("server_password", e.target.checked)}
          />
          Admins dürfen ein Server-Passwort setzen
        </label>
        <label className="check">
          <input type="checkbox" checked={quota.custom_icons} onChange={(e) => q("custom_icons", e.target.checked)} />
          Admins dürfen eigene Icons hochladen
        </label>
      </fieldset>
      {p.createdKey && (
        <div className="created-key">
          <span>Admin-Schlüssel:</span>
          <span className="mono">{p.createdKey}</span>
          <CopyButton text={p.createdKey} />
        </div>
      )}
      {v && (
        <div className="actions" style={{ justifyContent: "flex-start" }}>
          <button onClick={() => p.onSend({ CreateVServerAdminKey: { id: v.id } })}>Admin-Schlüssel erzeugen</button>
        </div>
      )}
      {confirmDelete && v && (
        <p className="hint">Wirklich löschen? Alle Nutzer werden getrennt; die Daten werden noch eine Zeit lang aufbewahrt (normalerweise 30 Tage) und dann endgültig gelöscht.</p>
      )}
      <div className="actions">
        {v && !isDefault && !confirmDelete && (
          <button className="danger" onClick={() => setConfirmDelete(true)}>
            Löschen …
          </button>
        )}
        {confirmDelete && v && (
          <>
            <button onClick={() => setConfirmDelete(false)}>Abbrechen</button>
            <button className="danger" onClick={() => p.onSend({ DeleteVServer: { id: v.id } })}>
              Server löschen
            </button>
          </>
        )}
        <span className="grow" />
        <button className="primary" disabled={!name.trim() || (!v && !slug)} onClick={save}>
          {v ? "Speichern" : "VServer anlegen"}
        </button>
      </div>
    </div>
  );
}

function InstanceSettingsForm(p: { settings: InstanceSettings; onSend: (msg: ClientMsg) => void }) {
  const [perIp, setPerIp] = useState(p.settings.max_connections_per_ip);
  return (
    <fieldset>
      <legend>Instanz</legend>
      <div className="key-create" style={{ alignItems: "center", flexWrap: "wrap" }}>
        <label className="check">
          Verbindungen pro IP-Adresse (alle VServer zusammen)
          <input
            type="number"
            min={1}
            max={64}
            value={perIp}
            style={{ width: 80 }}
            onChange={(e) => setPerIp(Math.max(1, Math.min(64, Number(e.target.value) || 1)))}
          />
        </label>
        <button
          disabled={perIp === p.settings.max_connections_per_ip}
          onClick={() => p.onSend({ SetInstanceSettings: { max_connections_per_ip: perIp } })}
        >
          Übernehmen
        </button>
      </div>
    </fieldset>
  );
}

function InstanceAdmins(p: {
  admins: InstanceAdminInfo[];
  instanceKey: string | null;
  myUid: string;
  onSend: (msg: ClientMsg) => void;
}) {
  const [confirm, setConfirm] = useState<string | null>(null);
  return (
    <fieldset>
      <legend>Instanz-Admins</legend>
      <ul className="admin-list">
        {p.admins.map((a) => (
          <li key={a.uid}>
            <span title={a.uid}>
              {a.name || "(unbekannt)"} <span className="hint mono">{a.uid.slice(0, 8)}…</span>
              {a.uid === p.myUid && <span className="hint"> (du)</span>}
            </span>
            {a.uid !== p.myUid &&
              (confirm === a.uid ? (
                <span className="actions" style={{ margin: 0 }}>
                  <button className="small" onClick={() => setConfirm(null)}>
                    Abbrechen
                  </button>
                  <button
                    className="small danger"
                    onClick={() => {
                      p.onSend({ RemoveInstanceAdmin: { uid: a.uid } });
                      setConfirm(null);
                    }}
                  >
                    Rechte entfernen
                  </button>
                </span>
              ) : (
                <button className="small" onClick={() => setConfirm(a.uid)}>
                  Entfernen …
                </button>
              ))}
          </li>
        ))}
      </ul>
      <div className="actions" style={{ justifyContent: "flex-start" }}>
        <button onClick={() => p.onSend("CreateInstanceKey")}>Instanz-Schlüssel erzeugen</button>
        <span className="hint">für einen weiteren Hauptadmin, gilt einmal und eine Stunde lang</span>
      </div>
      {p.instanceKey && (
        <div className="created-key">
          <span className="mono">{p.instanceKey}</span>
          <CopyButton text={p.instanceKey} />
        </div>
      )}
    </fieldset>
  );
}
