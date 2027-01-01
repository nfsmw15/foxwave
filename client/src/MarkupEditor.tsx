// Text field for the light markup, with buttons and the result next to it.
import { useEffect, useRef } from "react";
import { COLORS, Markup } from "./markup";
import { toggleLineMark, toggleLook, type Edited, type Look } from "./markupEdit";

export function MarkupEditor(p: {
  value: string;
  onChange: (text: string) => void;
  label: string;
  placeholder: string;
  disabled?: boolean;
}) {
  const text = p.value;
  const area = useRef<HTMLTextAreaElement>(null);
  const cursor = useRef<[number, number] | null>(null);
  useEffect(() => {
    if (!cursor.current) return;
    area.current?.focus();
    area.current?.setSelectionRange(...cursor.current);
    cursor.current = null;
  }, [text]);

  const change = (t: string, from?: number, to?: number) => {
    if (from !== undefined) cursor.current = [from, to ?? from];
    p.onChange(t);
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

  return (
    <>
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
          disabled={p.disabled}
          placeholder={p.placeholder}
          aria-label={p.label}
          onChange={(e) => change(e.target.value)}
        />
        <div className="md-preview">
          {text.trim() ? <Markup text={text} /> : <p className="hint">Hier erscheint die Vorschau.</p>}
        </div>
      </div>
    </>
  );
}

/** Characters as the server counts them (an emoji is one or few, not its bytes). */
export const textLength = (text: string) => [...text].length;
