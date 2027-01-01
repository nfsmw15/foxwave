// Editor for a channel's description.
import { useEffect, useState } from "react";
import { channelLabel, type ChannelInfo } from "./api";
import { Modal } from "./Dialogs";
import { MAX_DESCRIPTION } from "./markup";
import { MarkupEditor, textLength } from "./MarkupEditor";

export function DescriptionDialog(p: {
  channel: ChannelInfo;
  /** null while it is still being fetched */
  text: string | null;
  onSave: (text: string) => void;
  onClose: () => void;
}) {
  const [text, setText] = useState(p.text ?? "");
  const [touched, setTouched] = useState(false);
  useEffect(() => {
    if (p.text !== null && !touched) setText(p.text);
  }, [p.text, touched]);
  const length = textLength(text);
  const loading = p.text === null;
  return (
    <Modal title={`Beschreibung von „${channelLabel(p.channel.name)}“`} onClose={p.onClose}>
      <MarkupEditor
        label="Beschreibung"
        value={text}
        disabled={loading}
        placeholder={loading ? "Lade …" : "Regeln, Links, Termine …"}
        onChange={(t) => {
          setTouched(true);
          setText(t);
        }}
      />
      <p className="hint">
        Jeder auf dem Server kann die Beschreibung lesen, auch ohne Zutritt zum Kanal. Eigene Farben gehen mit{" "}
        {"{#ff8800}Text{/}"}.
      </p>
      <div className="actions">
        <span className={length > MAX_DESCRIPTION ? "error" : "hint"}>
          {length} von {MAX_DESCRIPTION} Zeichen
        </span>
        <span className="grow" />
        <button onClick={p.onClose}>Abbrechen</button>
        <button
          className="primary"
          disabled={loading || length > MAX_DESCRIPTION}
          onClick={() => {
            if (text !== p.text) p.onSave(text);
            p.onClose();
          }}
        >
          Speichern
        </button>
      </div>
    </Modal>
  );
}
