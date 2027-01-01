// What the buttons of the description editor do to the text. Marks can be
// combined in any order: a line has at most one mark at its start (heading,
// list, quote), and each stretch of text carries every look at most once.

/** Has to stay at the very start of its line to work. */
const LINE_MARK = /^(#{1,3}|[-•]|\d{1,3}[.)]|>) /;
const COLOR_OPEN = /\{(?:rot|orange|gelb|grün|blau|lila|pink|grau|#[0-9a-f]{6})\}/gi;

export type Look = "bold" | "italic" | "strike" | { color: string };
interface Looks {
  color: string | null;
  strike: boolean;
  bold: boolean;
  italic: boolean;
}
/** The new text and what is selected in it. */
export type Edited = [text: string, from: number, to: number];

const PLAIN: Looks = { color: null, strike: false, bold: false, italic: false };
const lineStart = (text: string, at: number) => text.slice(0, at).lastIndexOf("\n") + 1;
const lineMark = (line: string) => LINE_MARK.exec(line)?.[0] ?? "";

/** Takes off the pair of marks right around `inner`, if there is one. */
function peel(left: string, right: string, looks: Looks): [string, string] | null {
  if (left.endsWith("~~") && right.startsWith("~~")) {
    looks.strike = true;
    return [left.slice(0, -2), right.slice(2)];
  }
  if (left.endsWith("**") && right.startsWith("**")) {
    looks.bold = true;
    return [left.slice(0, -2), right.slice(2)];
  }
  if (left.endsWith("*") && right.startsWith("*")) {
    looks.italic = true;
    return [left.slice(0, -1), right.slice(1)];
  }
  const color = /\{([^{}\s]{2,10})\}$/.exec(left);
  if (color && color[0].match(COLOR_OPEN) && right.startsWith("{/}")) {
    looks.color ??= color[1];
    return [left.slice(0, -color[0].length), right.slice(3)];
  }
  return null;
}

/** The same for marks inside the selection, at both of its ends. */
function unwrap(s: string, looks: Looks): string {
  for (;;) {
    const m =
      /^~~((?:(?!~~).)+)~~$/.exec(s) ?? /^\*\*((?:[^*]|\*[^*]+\*)+)\*\*$/.exec(s) ?? /^\*((?:\*\*[^*]+\*\*|[^*])+)\*$/.exec(s);
    if (m) {
      if (s.startsWith("~~")) looks.strike = true;
      else if (s.startsWith("**")) looks.bold = true;
      else looks.italic = true;
      s = m[1];
      continue;
    }
    const c = /^\{([^{}\s]{2,10})\}((?:(?!\{\/\}).)+)\{\/\}$/.exec(s);
    if (!c || !`{${c[1]}}`.match(COLOR_OPEN)) return s;
    looks.color ??= c[1];
    s = c[2];
  }
}

/** Removes a look from parts of the text, before all of it gets it. */
function without(s: string, look: Look): string {
  if (look === "bold") return s.replace(/\*\*/g, "");
  if (look === "strike") return s.replace(/~~/g, "");
  if (look === "italic") return s.replace(/\*+/g, (stars) => (stars.length % 2 ? stars.slice(1) : stars));
  return s.replace(COLOR_OPEN, "").replace(/\{\/\}/g, "");
}

const has = (l: Looks, look: Look) =>
  typeof look === "string" ? l[look] : l.color?.toLowerCase() === look.color.toLowerCase();
const set = (l: Looks, look: Look, on: boolean): Looks =>
  typeof look === "string" ? { ...l, [look]: on } : { ...l, color: on ? look.color : null };

function marks(l: Looks): [string, string] {
  const stars = (l.bold ? "**" : "") + (l.italic ? "*" : "");
  const strike = l.strike ? "~~" : "";
  return [(l.color ? `{${l.color}}` : "") + strike + stars, stars + strike + (l.color ? "{/}" : "")];
}

/** Gives the selection a look; the same look again takes it away, another
 * color replaces the color. Without a selection a sample is put in. */
export function toggleLook(text: string, a: number, b: number, look: Look, sample: string): Edited {
  const start = lineStart(text, a);
  const content = start + lineMark(text.slice(start)).length;

  if (!text.slice(a, b).includes("\n")) {
    const from = Math.max(a, content);
    const to = Math.max(b, from);
    const looks = { ...PLAIN };
    let inner = unwrap(text.slice(from, to), looks);
    const nextLine = text.indexOf("\n", to);
    const end = nextLine < 0 ? text.length : nextLine;
    let sides: [string, string] = [text.slice(content, from), text.slice(to, end)];
    if (inner) for (let p = peel(...sides, looks); p; p = peel(...sides, looks)) sides = p;
    const on = !has(looks, look);
    inner = without(inner, look) || sample;
    const [open, close] = marks(set(looks, look, on));
    const at = content + sides[0].length + open.length;
    return [
      text.slice(0, content) + sides[0] + open + inner + close + sides[1] + text.slice(end),
      at,
      at + inner.length,
    ];
  }

  // Looks end with the line, so each line gets its own marks.
  const from = a < content ? start : a;
  const lines = text
    .slice(from, b)
    .split("\n")
    .map((line, i) => {
      const mark = i === 0 && from !== start ? "" : lineMark(line);
      const looks = { ...PLAIN };
      return { mark, looks, inner: unwrap(line.slice(mark.length), looks) };
    });
  const filled = lines.filter((l) => l.inner.trim());
  const on = !filled.every((l) => has(l.looks, look));
  const changed = lines
    .map((l) => {
      if (!l.inner.trim()) return l.mark + l.inner;
      const [open, close] = marks(set(l.looks, look, on));
      return l.mark + open + without(l.inner, look) + close;
    })
    .join("\n");
  return [text.slice(0, from) + changed + text.slice(b), from, from + changed.length];
}

/** Starts the selected lines with `mark` instead of the one they have; the
 * same mark again takes it away. */
export function toggleLineMark(text: string, a: number, b: number, mark: string): Edited {
  const start = lineStart(text, a);
  const lines = text.slice(start, b).split("\n");
  // A selection ending within the mark would otherwise cut it in two.
  if (lines.length === 1) lines[0] = text.slice(start, Math.max(b, start + lineMark(text.slice(start)).length));
  const length = lines.join("\n").length;
  const remove = lines.every((l) => lineMark(l) === mark);
  const changed = lines.map((l) => (remove ? "" : mark) + l.slice(lineMark(l).length)).join("\n");
  const end = start + changed.length;
  return [text.slice(0, start) + changed + text.slice(start + length), end, end];
}
