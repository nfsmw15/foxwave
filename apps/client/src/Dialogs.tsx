import { useState, type ReactNode } from "react";
import type { ChannelInfo, ClientInfo, ClientMsg } from "./api";

export function Modal(p: { title: string; onClose: () => void; children: ReactNode; wide?: boolean }) {
  return (
    <div className="backdrop" onMouseDown={(e) => e.target === e.currentTarget && p.onClose()}>
      <div className={p.wide ? "modal wide" : "modal"} onKeyDown={(e) => e.key === "Escape" && p.onClose()}>
        <h2>{p.title}</h2>
        {p.children}
      </div>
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

export function ChannelDialog(p: {
  parent: number | null;
  parentName?: string;
  edit?: ChannelInfo;
  onSubmit: (msg: ClientMsg) => void;
  onClose: () => void;
}) {
  const [name, setName] = useState(p.edit?.name ?? "");
  const [topic, setTopic] = useState(p.edit?.topic ?? "");
  const [password, setPassword] = useState("");
  const [removePassword, setRemovePassword] = useState(false);

  const submit = () => {
    if (!name.trim()) return;
    if (p.edit) {
      p.onSubmit({
        EditChannel: {
          channel: p.edit.id,
          name: name !== p.edit.name ? name : null,
          topic: topic !== p.edit.topic ? topic : null,
          password: removePassword ? "" : password ? password : null,
        },
      });
    } else {
      p.onSubmit({ CreateChannel: { parent: p.parent, name, topic, password: password || null } });
    }
    p.onClose();
  };

  const title = p.edit
    ? `Kanal „${p.edit.name}“ bearbeiten`
    : p.parentName
      ? `Unterkanal in „${p.parentName}“`
      : "Kanal erstellen";

  return (
    <Modal title={title} onClose={p.onClose}>
      <label>
        Name
        <input autoFocus maxLength={64} value={name} onChange={(e) => setName(e.target.value)} />
      </label>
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
      <div className="actions">
        <button onClick={p.onClose}>Abbrechen</button>
        <button className="primary" disabled={!name.trim()} onClick={submit}>
          {p.edit ? "Speichern" : "Erstellen"}
        </button>
      </div>
    </Modal>
  );
}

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
