import { useEffect, useState } from "react";
import { api, errorText, type Device, type Settings, type TransmitMode } from "./api";
import { Modal } from "./Dialogs";
import { LevelMeter } from "./App";
import { applyAppearance } from "./appearance";
import { ActivitySection } from "./ActivitySection";
import { IdentitiesSection } from "./Identities";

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

type Section = "audio" | "keys" | "look" | "notify" | "activity" | "general" | "identities";

export function SettingsDialog(p: {
  settings: Settings;
  level: number;
  connected: boolean;
  onSave: (s: Settings) => Promise<void>;
  onClose: () => void;
}) {
  const [s, setS] = useState<Settings>(p.settings);
  const [devices, setDevices] = useState<{ inputs: Device[]; outputs: Device[] }>({ inputs: [], outputs: [] });
  const [section, setSection] = useState<Section>("audio");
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

  // Appearance changes show right away (and are undone on cancel).
  useEffect(() => {
    applyAppearance(s);
  }, [s]);

  const save = async () => {
    try {
      await p.onSave(s);
      p.onClose();
    } catch (e) {
      setError(errorText(e));
    }
  };

  const cancel = () => {
    applyAppearance(p.settings);
    // Undo live-applied values.
    api.saveSettings(p.settings).finally(p.onClose);
  };

  const modes: [TransmitMode, string][] = [
    ["voice_activation", "Sprachaktivierung"],
    ["push_to_talk", "Push-to-Talk"],
    ["continuous", "Dauerhaft senden"],
  ];

  const sections: [Section, string][] = [
    ["audio", "Audio"],
    ["keys", "Tastenkürzel"],
    ["look", "Darstellung"],
    ["notify", "Benachrichtigungen"],
    ["activity", "Spielstatus"],
    ["general", "Allgemein"],
    ["identities", "Identitäten"],
  ];

  return (
    <Modal title="Einstellungen" onClose={cancel} wide>
      <div className="settings-layout">
        <ul className="settings-nav">
          {sections.map(([key, label]) => (
            <li key={key}>
              <button className={section === key ? "selected" : undefined} onClick={() => setSection(key)}>
                {label}
              </button>
            </li>
          ))}
        </ul>
        <div className="settings-page">
          {section === "audio" && (
            <>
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
                  <p className="hint">
                    Taste: {s.ptt_shortcut || "keine"} – ändern unter „Tastenkürzel“.
                  </p>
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
              </fieldset>
              <fieldset>
                <legend>Verarbeitung</legend>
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
            </>
          )}

          {section === "keys" && (
            <>
              <p className="hint">
                Die Tasten wirken überall, auch wenn Foxwave im Hintergrund ist. Feld anklicken und die gewünschte
                Taste oder Tastenkombination drücken.
              </p>
              <HotkeyRow
                label="Push-to-Talk"
                value={s.ptt_shortcut}
                onChange={(v) => set("ptt_shortcut", v)}
                note={s.transmit_mode === "push_to_talk" ? undefined : "nur im Modus Push-to-Talk aktiv"}
              />
              <HotkeyRow
                label="Mikrofon an/aus"
                value={s.hotkeys.mute}
                onChange={(v) => set("hotkeys", { ...s.hotkeys, mute: v })}
              />
              <HotkeyRow
                label="Ton an/aus"
                value={s.hotkeys.deafen}
                onChange={(v) => set("hotkeys", { ...s.hotkeys, deafen: v })}
              />
              <HotkeyRow
                label="Abwesend an/aus"
                value={s.hotkeys.away}
                onChange={(v) => set("hotkeys", { ...s.hotkeys, away: v })}
              />
            </>
          )}

          {section === "look" && (
            <>
              <label>
                Farbschema
                <select value={s.theme} onChange={(e) => set("theme", e.target.value as Settings["theme"])}>
                  <option value="dark">Dunkel</option>
                  <option value="light">Hell</option>
                  <option value="system">Wie das System</option>
                </select>
              </label>
              <label>
                Chat
                <select
                  value={s.chat_layout}
                  onChange={(e) => set("chat_layout", e.target.value as Settings["chat_layout"])}
                >
                  <option value="side">Rechts unter den Infos</option>
                  <option value="bottom">Unten über die ganze Breite</option>
                </select>
              </label>
              <label>
                Schriftgröße
                <select value={s.font_scale} onChange={(e) => set("font_scale", Number(e.target.value))}>
                  <option value={0.9}>Klein</option>
                  <option value={1}>Normal</option>
                  <option value={1.15}>Groß</option>
                  <option value={1.3}>Sehr groß</option>
                </select>
              </label>
              <p className="hint">Änderungen sieht man sofort; „Abbrechen“ nimmt sie zurück.</p>
            </>
          )}

          {section === "notify" && (
            <>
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
              <label className="check">
                <input
                  type="checkbox"
                  checked={s.desktop_notifications}
                  onChange={(e) => set("desktop_notifications", e.target.checked)}
                />
                Desktop-Benachrichtigung bei Erwähnungen und Anstupsen, wenn das Fenster nicht vorne ist
              </label>
            </>
          )}

          {section === "identities" && (
            <IdentitiesSection onDefaultChanged={(id) => set("default_identity", id)} />
          )}

          {section === "activity" && <ActivitySection value={s.activity} onChange={(v) => set("activity", v)} />}

          {section === "general" && (
            <>
              <label className="check">
                <input
                  type="checkbox"
                  checked={s.close_to_tray}
                  onChange={(e) => set("close_to_tray", e.target.checked)}
                />
                Beim Schließen im Systembereich weiterlaufen (Beenden über das Tray-Symbol)
              </label>
              <label className="check">
                <input
                  type="checkbox"
                  checked={s.hide_from_taskbar}
                  onChange={(e) => set("hide_from_taskbar", e.target.checked)}
                />
                Nicht in der Taskleiste anzeigen, nur als Symbol bei der Uhr (auch bei offenem Fenster)
              </label>
              <label className="check">
                <input
                  type="checkbox"
                  checked={s.hear_background}
                  onChange={(e) => set("hear_background", e.target.checked)}
                />
                Server in Hintergrund-Tabs weiter hören (gesprochen wird immer nur im Tab vorne)
              </label>
              <label className="check">
                <input
                  type="checkbox"
                  checked={s.favorites_new_tab}
                  onChange={(e) => set("favorites_new_tab", e.target.checked)}
                />
                Favoriten in einem neuen Tab öffnen (sonst ersetzen sie den Server im aktuellen Tab)
              </label>
              <label className="check">
                <input
                  type="checkbox"
                  checked={s.check_updates}
                  onChange={(e) => set("check_updates", e.target.checked)}
                />
                Täglich nach Updates suchen (fragt bei GitHub nach, dabei wird deine IP-Adresse übertragen)
              </label>
            </>
          )}
        </div>
      </div>

      {error && <p className="error">{error}</p>}
      <div className="actions">
        <span className="grow" />
        <button onClick={cancel}>Abbrechen</button>
        <button className="primary" onClick={save}>
          Speichern
        </button>
      </div>
    </Modal>
  );
}

/** A global key: click, then press the keys (Esc cancels, the × removes it). */
function HotkeyRow(p: { label: string; value: string; onChange: (v: string) => void; note?: string }) {
  const [recording, setRecording] = useState(false);
  return (
    <div className="hotkey-row">
      <span>
        {p.label}
        {p.note && <span className="hint"> ({p.note})</span>}
      </span>
      <input
        readOnly
        value={recording ? "Taste drücken …" : p.value || "– keine –"}
        onFocus={() => setRecording(true)}
        onBlur={() => setRecording(false)}
        onKeyDown={(e) => {
          e.preventDefault();
          if (e.key === "Escape") {
            (e.target as HTMLInputElement).blur();
            return;
          }
          const acc = accelerator(e);
          if (acc) {
            p.onChange(acc);
            (e.target as HTMLInputElement).blur();
          }
        }}
      />
      <button className="small" title="Taste entfernen" disabled={!p.value} onClick={() => p.onChange("")}>
        ×
      </button>
    </div>
  );
}
