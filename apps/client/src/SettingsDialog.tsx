import { useEffect, useState } from "react";
import { api, errorText, type Device, type Settings, type TransmitMode } from "./api";
import { Modal } from "./Dialogs";
import { LevelMeter } from "./App";

const MODIFIER_CODES = new Set([
  "ShiftLeft",
  "ShiftRight",
  "ControlLeft",
  "ControlRight",
  "AltLeft",
  "AltRight",
  "MetaLeft",
  "MetaRight",
]);

/** Turns a key press into a global-shortcut accelerator such as "Ctrl+KeyT" or "F8". */
function accelerator(e: React.KeyboardEvent): string | null {
  if (MODIFIER_CODES.has(e.code)) return null;
  const parts: string[] = [];
  if (e.ctrlKey) parts.push("Ctrl");
  if (e.altKey) parts.push("Alt");
  if (e.shiftKey) parts.push("Shift");
  if (e.metaKey) parts.push("Super");
  parts.push(e.code);
  return parts.join("+");
}

export function SettingsDialog(p: {
  settings: Settings;
  level: number;
  connected: boolean;
  onSave: (s: Settings) => Promise<void>;
  onClose: () => void;
}) {
  const [s, setS] = useState<Settings>(p.settings);
  const [devices, setDevices] = useState<{ inputs: Device[]; outputs: Device[] }>({ inputs: [], outputs: [] });
  const [recording, setRecording] = useState(false);
  const [test, setTest] = useState<"off" | "local" | "server">("off");
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    api.listDevices().then(setDevices).catch((e) => setError(errorText(e)));
    // Open the microphone so the level meter works while not connected.
    api.audioPreview(true);
    return () => {
      api.setLoopback(false);
      api.setEchoTest(false);
      api.audioPreview(false);
    };
  }, []);

  const switchTest = async (next: "off" | "local" | "server") => {
    try {
      await api.setLoopback(next === "local");
      await api.setEchoTest(next === "server");
      setTest(next);
    } catch (e) {
      setError(errorText(e));
    }
  };

  const set = <K extends keyof Settings>(k: K, v: Settings[K]) => setS((old) => ({ ...old, [k]: v }));

  // Threshold, gain and volume take effect live so the meter reflects them.
  useEffect(() => {
    const t = setTimeout(() => {
      api.saveSettings(s).catch((e) => setError(errorText(e)));
    }, 150);
    return () => clearTimeout(t);
  }, [s.vad_threshold_db, s.input_gain, s.output_volume, s.noise_suppression, s.echo_cancellation, s.auto_gain, s.transmit_mode]);

  const save = async () => {
    try {
      await p.onSave(s);
      p.onClose();
    } catch (e) {
      setError(errorText(e));
    }
  };

  const cancel = () => {
    // Undo live-applied values.
    api.saveSettings(p.settings).finally(p.onClose);
  };

  const modes: [TransmitMode, string][] = [
    ["voice_activation", "Sprachaktivierung"],
    ["push_to_talk", "Push-to-Talk"],
    ["continuous", "Dauerhaft senden"],
  ];

  return (
    <Modal title="Einstellungen" onClose={cancel} wide>
      <div className="grid">
        <label>
          Mikrofon
          <select value={s.input_device ?? ""} onChange={(e) => set("input_device", e.target.value || null)}>
            <option value="">Systemstandard</option>
            {devices.inputs.map((d) => (
              <option key={d.id} value={d.id}>
                {d.name}
              </option>
            ))}
          </select>
        </label>
        <label>
          Lautsprecher
          <select value={s.output_device ?? ""} onChange={(e) => set("output_device", e.target.value || null)}>
            <option value="">Systemstandard</option>
            {devices.outputs.map((d) => (
              <option key={d.id} value={d.id}>
                {d.name}
              </option>
            ))}
          </select>
        </label>
      </div>

      <fieldset>
        <legend>Senden</legend>
        <div className="radios">
          {modes.map(([m, label]) => (
            <label key={m} className="check">
              <input type="radio" checked={s.transmit_mode === m} onChange={() => set("transmit_mode", m)} />
              {label}
            </label>
          ))}
        </div>
        {s.transmit_mode === "voice_activation" && (
          <label>
            Schwelle: {s.vad_threshold_db.toFixed(0)} dB
            <input
              type="range"
              min={-70}
              max={0}
              step={1}
              value={s.vad_threshold_db}
              onChange={(e) => set("vad_threshold_db", Number(e.target.value))}
            />
          </label>
        )}
        {s.transmit_mode === "push_to_talk" && (
          <label>
            Taste
            <input
              readOnly
              value={recording ? "Taste drücken …" : s.ptt_shortcut}
              onFocus={() => setRecording(true)}
              onBlur={() => setRecording(false)}
              onKeyDown={(e) => {
                e.preventDefault();
                const acc = accelerator(e);
                if (acc) {
                  set("ptt_shortcut", acc);
                  setRecording(false);
                  (e.target as HTMLInputElement).blur();
                }
              }}
            />
          </label>
        )}
        <div className="meter-row">
          <span>Pegel</span>
          <LevelMeter db={p.level} threshold={s.transmit_mode === "voice_activation" ? s.vad_threshold_db : null} />
        </div>
        <div className="test-row">
          <span>Mich selbst hören:</span>
          <button
            className={test === "local" ? "toggle-test on" : "toggle-test"}
            onClick={() => switchTest(test === "local" ? "off" : "local")}
          >
            {test === "local" ? "Test beenden" : "Lokal"}
          </button>
          <button
            className={test === "server" ? "toggle-test on" : "toggle-test"}
            disabled={!p.connected}
            title={p.connected ? undefined : "Nur mit Serververbindung"}
            onClick={() => switchTest(test === "server" ? "off" : "server")}
          >
            {test === "server" ? "Test beenden" : "Über den Server"}
          </button>
        </div>
        {test !== "off" && (
          <p className="hint">
            {test === "local"
              ? "Du hörst dich so, wie andere dich hören, ohne Netzwerk. Es wird nichts gesendet."
              : "Deine Stimme geht zum Server und nur zu dir zurück, mit echter Netzwerkverzögerung. Die anderen hören nichts."}{" "}
            Kopfhörer verwenden, sonst gibt es Rückkopplungen.
            {s.transmit_mode === "push_to_talk" && ` Zum Sprechen ${s.ptt_shortcut} gedrückt halten.`}
          </p>
        )}
        <label className="check">
          <input
            type="checkbox"
            checked={s.noise_suppression}
            onChange={(e) => set("noise_suppression", e.target.checked)}
          />
          Rauschunterdrückung
        </label>
        <label className="check">
          <input
            type="checkbox"
            checked={s.echo_cancellation}
            onChange={(e) => set("echo_cancellation", e.target.checked)}
          />
          Echounterdrückung (wichtig ohne Headset, über Lautsprecher)
        </label>
        <label className="check">
          <input type="checkbox" checked={s.auto_gain} onChange={(e) => set("auto_gain", e.target.checked)} />
          Automatische Lautstärke (gleicht leises und lautes Sprechen aus)
        </label>
      </fieldset>

      <fieldset>
        <legend>Benachrichtigungstöne</legend>
        <label className="check">
          <input
            type="checkbox"
            checked={s.sounds_enabled}
            onChange={(e) => set("sounds_enabled", e.target.checked)}
          />
          Töne abspielen (Betreten, Verlassen, Nachrichten, Stummschalten, Verbindung)
        </label>
        <label>
          Lautstärke der Töne: {Math.round(s.sounds_volume * 100)} %
          <input
            type="range"
            min={0}
            max={1}
            step={0.05}
            value={s.sounds_volume}
            disabled={!s.sounds_enabled}
            onChange={(e) => set("sounds_volume", Number(e.target.value))}
          />
        </label>
      </fieldset>

      <label className="check">
        <input type="checkbox" checked={s.close_to_tray} onChange={(e) => set("close_to_tray", e.target.checked)} />
        Beim Schließen im Systembereich weiterlaufen (Beenden über das Tray-Symbol)
      </label>
      <label className="check">
        <input
          type="checkbox"
          checked={s.hear_background}
          onChange={(e) => set("hear_background", e.target.checked)}
        />
        Server in Hintergrund-Tabs weiter hören (gesprochen wird immer nur im Tab vorne)
      </label>

      <div className="grid">
        <label>
          Mikrofon-Verstärkung: {Math.round(s.input_gain * 100)} %
          <input
            type="range"
            min={0}
            max={3}
            step={0.05}
            value={s.input_gain}
            onChange={(e) => set("input_gain", Number(e.target.value))}
          />
        </label>
        <label>
          Gesamtlautstärke: {Math.round(s.output_volume * 100)} %
          <input
            type="range"
            min={0}
            max={2}
            step={0.05}
            value={s.output_volume}
            onChange={(e) => set("output_volume", Number(e.target.value))}
          />
        </label>
      </div>

      {error && <p className="error">{error}</p>}
      <div className="actions">
        <button onClick={cancel}>Abbrechen</button>
        <button className="primary" onClick={save}>
          Speichern
        </button>
      </div>
    </Modal>
  );
}
