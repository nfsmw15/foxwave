// The light markup of channel descriptions. It only ever builds React
// elements from a fixed set (no HTML from the text, no pictures from other
// sites: opening a channel must not contact anyone).
import { Fragment, type ReactNode } from "react";
import { api } from "./api";

export const MAX_DESCRIPTION = 4000;

export const COLORS: [string, string][] = [
  ["rot", "#ef6b6b"],
  ["orange", "#ff8a45"],
  ["gelb", "#f2b84b"],
  ["grün", "#4fd08a"],
  ["blau", "#6fa2ff"],
  ["lila", "#b98cff"],
  ["pink", "#ff7ab8"],
  ["grau", "#8b93a5"],
];

function colorOf(name: string): string | null {
  const known = COLORS.find(([n]) => n === name.toLowerCase());
  return known ? known[1] : /^#[0-9a-f]{6}$/i.test(name) ? name : null;
}

/** Bold may contain italic and the other way round ("***a** b*"). */
const INLINE =
  /\*\*((?:[^*]|\*[^*]+\*)+?)\*\*|~~(.+?)~~|\*(?!\s)((?:\*\*[^*]+\*\*|[^*])+?)\*(?!\*)|`([^`]+)`|\{([^{}\s]{2,10})\}(.+?)\{\/\}|\[([^\[\]]+)\]\((https?:\/\/[^\s<>"'()]+)\)|(https?:\/\/[^\s<>"']+)/i;

function Link({ url, children }: { url: string; children: ReactNode }) {
  return (
    <a title={url} onClick={() => api.openLink(url).catch(() => {})}>
      {children}
    </a>
  );
}

/** The site a named link leads to, so its text can't pretend otherwise. */
function host(url: string): string {
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
}

/** What a color spans, past colors within it: up to its own "{/}". */
function upToItsEnd(text: string): string | null {
  let open = 1;
  for (const m of text.matchAll(/\{([^{}\s]{1,10})\}/g)) {
    if (m[1] === "/") open--;
    else if (colorOf(m[1])) open++;
    if (!open) return text.slice(0, m.index);
  }
  return null;
}

function inline(text: string, depth = 0): ReactNode {
  const out: ReactNode[] = [];
  let rest = text;
  while (rest) {
    const m = depth < 6 ? INLINE.exec(rest) : null;
    if (!m) {
      out.push(rest);
      break;
    }
    if (m.index) out.push(rest.slice(0, m.index));
    let used = m[0].length;
    const [, bold, strike, italic, code, color, colored, label, target, bare] = m;
    if (bold) out.push(<strong>{inline(bold, depth + 1)}</strong>);
    else if (strike) out.push(<s>{inline(strike, depth + 1)}</s>);
    else if (italic) out.push(<em>{inline(italic, depth + 1)}</em>);
    else if (code) out.push(<code>{code}</code>);
    else if (color) {
      const value = colorOf(color);
      if (value) {
        const open = color.length + 2;
        const inside = upToItsEnd(rest.slice(m.index + open)) ?? colored;
        used = open + inside.length + 3;
        out.push(<span style={{ color: value }}>{inline(inside, depth + 1)}</span>);
      }
      else {
        // Not a color: plain text, but what follows may still be markup.
        used = 1;
        out.push(rest[m.index]);
      }
    } else if (target) {
      out.push(
        <>
          <Link url={target}>{label}</Link> <span className="link-host">({host(target)})</span>
        </>,
      );
    } else if (bare) {
      const url = bare.replace(/[.,;:!?)\]]+$/, "");
      used = url.length;
      out.push(<Link url={url}>{url.replace(/^https?:\/\//, "")}</Link>);
    }
    rest = rest.slice(m.index + used);
  }
  return out.map((n, i) => <Fragment key={i}>{n}</Fragment>);
}

const BULLET = /^\s*[-•]\s+(.*)$/;
const NUMBER = /^\s*\d{1,3}[.)]\s+(.*)$/;
const QUOTE = /^>\s?(.*)$/;

export function Markup({ text }: { text: string }) {
  const lines = text.split("\n");
  const out: ReactNode[] = [];
  /** Takes all lines from `i` that match. */
  const take = (i: number, pattern: RegExp) => {
    const found: string[] = [];
    for (let m; i + found.length < lines.length && (m = pattern.exec(lines[i + found.length])); ) found.push(m[1]);
    return found;
  };
  const items = (list: string[]) => list.map((l, k) => <li key={k}>{inline(l)}</li>);
  for (let i = 0; i < lines.length; ) {
    const line = lines[i];
    const heading = /^(#{1,3})\s+(.+)$/.exec(line);
    const bullets = take(i, BULLET);
    const numbers = take(i, NUMBER);
    const quote = take(i, QUOTE);
    if (heading) {
      out.push(<div className={`md-h${heading[1].length}`}>{inline(heading[2])}</div>);
      i++;
    } else if (/^\s*-{3,}\s*$/.test(line)) {
      out.push(<hr />);
      i++;
    } else if (bullets.length) {
      out.push(<ul>{items(bullets)}</ul>);
      i += bullets.length;
    } else if (numbers.length) {
      out.push(<ol>{items(numbers)}</ol>);
      i += numbers.length;
    } else if (quote.length) {
      out.push(<blockquote>{quote.map((l, k) => <div key={k}>{inline(l) || "\u00a0"}</div>)}</blockquote>);
      i += quote.length;
    } else {
      out.push(line.trim() ? <div>{inline(line)}</div> : <div className="md-gap" />);
      i++;
    }
  }
  return (
    <div className="markup">
      {out.map((n, i) => (
        <Fragment key={i}>{n}</Fragment>
      ))}
    </div>
  );
}
