// Editor for a channel's description: text on the left, the result next to it.
import { useEffect, useRef, useState } from "react";
import { channelLabel, type ChannelInfo } from "./api";
import { Modal } from "./Dialogs";
import { COLORS, Markup, MAX_DESCRIPTION } from "./markup";

const LINE_MARK = /^(#{1,3}|-|>) /;

export function markLines(block: string, mark: string): string {
  const lines = block.split("\n");
  const remove = lines.every((l) => LINE_MARK.exec(l)?.[0] === mark);
  return lines.map((l) => (remove ? "" : mark) + l.replace(LINE_MARK, "")).join("\n");
}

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
  /** Puts marks around the selection (or a sample to type over). */
  const wrap = (before: string, after: string, sample: string) => {
    const el = area.current;
    if (!el) return;
    const [a, b] = [el.selectionStart, el.selectionEnd];
    const inner = text.slice(a, b) || sample;
    change(text.slice(0, a) + before + inner + after + text.slice(b), a + before.length, a + before.length + inner.length);
  };
  /** Starts every selected line with a mark instead of the one it has; the
   * same mark again takes it away. */
  const prefix = (mark: string) => {
    const el = area.current;
    if (!el) return;
    const start = text.slice(0, el.selectionStart).lastIndexOf("\n") + 1;
    const block = text.slice(start, el.selectionEnd);
    const marked = markLines(block, mark);
    const end = start + marked.length;
    change(text.slice(0, start) + marked + text.slice(el.selectionEnd), end);
  };

  const length = [...text].length;
  const loading = p.text === null;
  return (
    <Modal title={`Beschreibung von „${channelLabel(p.channel.name)}“`} onClose={p.onClose}>
      <div className="md-tools">
        <button onClick={() => prefix("# ")}>Überschrift</button>
        <button title="Fett" onClick={() => wrap("**", "**", "fett")}><b>F</b></button>
        <button title="Kursiv" onClick={() => wrap("*", "*", "kursiv")}><i>K</i></button>
        <button title="Durchgestrichen" onClick={() => wrap("~~", "~~", "durchgestrichen")}><s>S</s></button>
        <button onClick={() => prefix("- ")}>Liste</button>
        <button onClick={() => prefix("> ")}>Zitat</button>
        <button onClick={() => wrap("[", "](https://)", "Text")}>Link</button>
        <button onClick={() => wrap("", "\n---\n", "")}>Linie</button>
        <span className="swatches">
          {COLORS.map(([name, value]) => (
            <button
              key={name}
              className="swatch"
              style={{ background: value }}
              title={`Farbe: ${name}`}
              aria-label={`Farbe: ${name}`}
              onClick={() => wrap(`{${name}}`, "{/}", "Text")}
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
