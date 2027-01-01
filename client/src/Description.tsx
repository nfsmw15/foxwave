// Editor for a channel's description: text on the left, the result next to it.
import { useEffect, useRef, useState } from "react";
import { channelLabel, type ChannelInfo } from "./api";
import { Modal } from "./Dialogs";
import { COLORS, Markup, MAX_DESCRIPTION } from "./markup";
import { toggleLineMark, toggleLook, type Edited, type Look } from "./markupEdit";

export function DescriptionDialog(p: {
  channel: ChannelInfo;
  /** null while it is still being fetched */
  text: string | null;
  onSave: (text: string) => void;
  onClose: () => void;
}) {
  const [text, setText] = useState(p.text ?? "");
  const [touched, setTouched] = useState(false);
  const area = useRef<HTMLTextAreaElement>(null);
  const cursor = useRef<[number, number] | null>(null);
  useEffect(() => {
    if (p.text !== null && !touched) setText(p.text);
  }, [p.text, touched]);
  useEffect(() => {
    if (!cursor.current) return;
    area.current?.focus();
    area.current?.setSelectionRange(...cursor.current);
    cursor.current = null;
  }, [text]);

  const change = (t: string, from?: number, to?: number) => {
    if (from !== undefined) cursor.current = [from, to ?? from];
    setTouched(true);
    setText(t);
  };
  const edit = (f: (from: number, to: number) => Edited) => {
    const el = area.current;
    if (el) change(...f(el.selectionStart, el.selectionEnd));
  };
  const prefix = (mark: string) => edit((a, b) => toggleLineMark(text, a, b, mark));
  const look = (l: Look, sample: string) => edit((a, b) => toggleLook(text, a, b, l, sample));
  const link = () =>
    edit((a, b) => {
      const label = text.slice(a, b).replace(/\n/g, " ") || "Text";
      return [text.slice(0, a) + `[${label}](https://)` + text.slice(b), a + 1, a + 1 + label.length];
    });
  const rule = () => edit((_, b) => [text.slice(0, b) + "\n---\n" + text.slice(b), b + 5, b + 5]);

  const length = [...text].length;
  const loading = p.text === null;
  return (
    <Modal title={`Beschreibung von „${channelLabel(p.channel.name)}“`} onClose={p.onClose}>
      <div className="md-tools">
        <button onClick={() => prefix("# ")}>Überschrift</button>
        <button title="Fett" onClick={() => look("bold", "fett")}><b>F</b></button>
        <button title="Kursiv" onClick={() => look("italic", "kursiv")}><i>K</i></button>
        <button title="Durchgestrichen" onClick={() => look("strike", "durchgestrichen")}><s>S</s></button>
        <button onClick={() => prefix("- ")}>Liste</button>
        <button onClick={() => prefix("> ")}>Zitat</button>
        <button onClick={link}>Link</button>
        <button onClick={rule}>Linie</button>
        <span className="swatches">
          {COLORS.map(([name, value]) => (
            <button
              key={name}
              className="swatch"
              style={{ background: value }}
              title={`Farbe: ${name}`}
              aria-label={`Farbe: ${name}`}
              onClick={() => look({ color: name }, "Text")}
            />
          ))}
        </span>
      </div>
      <div className="md-editor">
        <textarea
          ref={area}
          value={text}
          disabled={loading}
          placeholder={loading ? "Lade …" : "Regeln, Links, Termine …"}
          onChange={(e) => change(e.target.value)}
        />
        <div className="md-preview">
          {text.trim() ? <Markup text={text} /> : <p className="hint">Hier erscheint die Vorschau.</p>}
        </div>
      </div>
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
