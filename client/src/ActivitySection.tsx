import { useEffect, useState } from "react";
import { api, errorText, type Activity } from "./api";

const PLACEHOLDER = "{spiel}";

/** Settings page: status from running games and programs. */
export function ActivitySection(p: { value: Activity; onChange: (v: Activity) => void }) {
  const [running, setRunning] = useState<{ game: string | null; programs: string[] }>({ game: null, programs: [] });
  const [error, setError] = useState<string | null>(null);
  const a = p.value;
  const set = (change: Partial<Activity>) => p.onChange({ ...a, ...change });

  const look = () => {
    api.runningPrograms().then(setRunning, (e) => setError(errorText(e)));
  };
  useEffect(look, []);

  const setProgram = (i: number, change: Partial<Activity["programs"][number]>) =>
    set({ programs: a.programs.map((x, n) => (n === i ? { ...x, ...change } : x)) });
  const preview = (x: Activity["programs"][number]) =>
    x.text.trim() && !x.game ? x.text : a.template.split(PLACEHOLDER).join(x.text.trim() || x.program);
  const hide = (game: string) => set({ hidden: [...a.hidden, game] });
  const isHidden = (game: string) => a.hidden.some((h) => h.toLowerCase() === game.toLowerCase());

  return (
    <>
      <label className="check">
        <input type="checkbox" checked={a.enabled} onChange={(e) => set({ enabled: e.target.checked })} />
        Spiele und Programme als Status anzeigen
      </label>
      <p className="hint">
        Solange etwas davon läuft, sehen die anderen es anstelle deines eigenen Status. Spiele aus Steam erkennt Foxwave
        von selbst. Gesucht wird nur auf diesem Computer, an die Server geht nur der fertige Text.
      </p>

      <label>
        Text bei Spielen
        <input
          value={a.template}
          maxLength={80}
          disabled={!a.enabled}
          onChange={(e) => set({ template: e.target.value })}
        />
        <span className="hint">
          {PLACEHOLDER} wird durch den Namen ersetzt: {a.template.split(PLACEHOLDER).join(running.game ?? "Portal 2")}
        </span>
      </label>

      <h3>Eigene Programme</h3>
      <p className="hint">
        Bei „Spiel“ trägst du den Namen ein, der im Text oben für {PLACEHOLDER} steht. Bei „Eigener Text“ steht im Status
        genau das, was du einträgst, zum Beispiel „Streamt gerade“ für OBS. Laufen mehrere, zählt das oberste, und sie
        gehen vor Steam-Spielen.
      </p>
      {a.programs.map((x, i) => (
        <div key={i} className="activity-row">
          <input
            value={x.program}
            placeholder="Programm"
            aria-label="Programm"
            disabled={!a.enabled}
            onChange={(e) => setProgram(i, { program: e.target.value })}
          />
          <select
            value={x.game ? "game" : "text"}
            aria-label="Art"
            disabled={!a.enabled}
            onChange={(e) => setProgram(i, { game: e.target.value === "game" })}
          >
            <option value="game">Spiel</option>
            <option value="text">Eigener Text</option>
          </select>
          <input
            value={x.text}
            maxLength={80}
            placeholder={x.game ? "Name des Spiels" : "Text im Status"}
            aria-label={x.game ? "Name des Spiels" : "Text im Status"}
            disabled={!a.enabled}
            onChange={(e) => setProgram(i, { text: e.target.value })}
          />
          <button
            className="small"
            title="Entfernen"
            disabled={!a.enabled}
            onClick={() => set({ programs: a.programs.filter((_, n) => n !== i) })}
          >
            ×
          </button>
          {x.program.trim() && <span className="hint">Im Status: {preview(x)}</span>}
        </div>
      ))}
      <div className="activity-add">
        <select
          value=""
          aria-label="Laufendes Programm hinzufügen"
          disabled={!a.enabled}
          onChange={(e) => set({ programs: [...a.programs, { program: e.target.value, text: "", game: true }] })}
        >
          <option value="">Laufendes Programm hinzufügen …</option>
          {running.programs.map((name) => (
            <option key={name} value={name}>
              {name}
            </option>
          ))}
        </select>
        <button disabled={!a.enabled} onClick={look}>
          Neu suchen
        </button>
        <button disabled={!a.enabled} onClick={() => set({ programs: [...a.programs, { program: "", text: "", game: true }] })}>
          Selbst eintragen
        </button>
      </div>

      <h3>Nie anzeigen</h3>
      {running.game && !isHidden(running.game) && (
        <div className="activity-add">
          <span className="grow">Läuft gerade: {running.game}</span>
          <button disabled={!a.enabled} onClick={() => running.game && hide(running.game)}>
            Nie anzeigen
          </button>
        </div>
      )}
      {a.hidden.map((game, i) => (
        <div key={i} className="activity-add">
          <input
            className="grow"
            value={game}
            placeholder="Name des Spiels wie in Steam"
            aria-label="Spiel"
            disabled={!a.enabled}
            onChange={(e) => set({ hidden: a.hidden.map((h, n) => (n === i ? e.target.value : h)) })}
          />
          <button
            className="small"
            title="Wieder anzeigen"
            disabled={!a.enabled}
            onClick={() => set({ hidden: a.hidden.filter((_, n) => n !== i) })}
          >
            ×
          </button>
        </div>
      ))}
      <div>
        <button disabled={!a.enabled} onClick={() => hide("")}>
          Spiel eintragen
        </button>
      </div>
      {error && <p className="error">{error}</p>}
    </>
  );
}
