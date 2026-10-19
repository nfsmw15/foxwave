// Help menu: about, the project's license and third-party licenses.
import { useEffect, useMemo, useState } from "react";
import { getVersion } from "@tauri-apps/api/app";
import { Modal } from "./Dialogs";

const COPYRIGHT = "Copyright © 2026 nfsmw15";

export function AboutDialog({ onClose, onLicense }: { onClose: () => void; onLicense: () => void }) {
  const [version, setVersion] = useState<string | null>(null);
  useEffect(() => {
    getVersion().then(setVersion, () => setVersion(null));
  }, []);
  return (
    <Modal title="Über VoiceChat" onClose={onClose}>
      <p>
        <strong>VoiceChat</strong>
        {version && ` ${version}`}
      </p>
      <p className="hint">
        Sprach- und Textchat mit Kanälen, Gruppenrechten und verschlüsselter Verbindung (QUIC/TLS 1.3, Opus).
      </p>
      <p className="hint">
        {COPYRIGHT}. Freie Software unter der GNU Affero General Public License, Version 3.{" "}
        <a className="link" onClick={onLicense}>
          Lizenz anzeigen
        </a>
      </p>
      <div className="actions">
        <span className="grow" />
        <button className="primary" autoFocus onClick={onClose}>
          Schließen
        </button>
      </div>
    </Modal>
  );
}

export function LicenseDialog({ onClose }: { onClose: () => void }) {
  const [text, setText] = useState<string | null>(null);
  useEffect(() => {
    fetch("/LICENSE.txt")
      .then((r) => (r.ok ? r.text() : Promise.reject()))
      .then(setText, () => setText(""));
  }, []);
  return (
    <Modal title="Lizenz" onClose={onClose} wide>
      <p>
        {COPYRIGHT}. VoiceChat ist freie Software: Du darfst es unter den Bedingungen der{" "}
        <strong>GNU Affero General Public License, Version 3</strong> nutzen, weitergeben und verändern. Wer eine
        veränderte Fassung weitergibt oder als Dienst im Netz anbietet, muss deren Quelltext unter derselben Lizenz
        zugänglich machen.
      </p>
      <p className="hint">Es gibt keinerlei Gewährleistung; Einzelheiten stehen im Lizenztext.</p>
      {text === null ? <p className="hint">Lade …</p> : text ? <pre className="license-text">{text}</pre> : null}
      <div className="actions">
        <span className="grow" />
        <button className="primary" autoFocus onClick={onClose}>
          Schließen
        </button>
      </div>
    </Modal>
  );
}

interface ThirdPartyLicense {
  id: string;
  name: string;
  text: string;
  packages: string[];
}

export function ThirdPartyDialog({ onClose }: { onClose: () => void }) {
  const [licenses, setLicenses] = useState<ThirdPartyLicense[] | null>(null);
  const [failed, setFailed] = useState(false);
  const [filter, setFilter] = useState("");
  useEffect(() => {
    fetch("/third-party-licenses.json")
      .then((r) => (r.ok ? r.json() : Promise.reject()))
      .then(setLicenses, () => setFailed(true));
  }, []);
  const shown = useMemo(() => {
    const q = filter.trim().toLowerCase();
    if (!licenses) return [];
    if (!q) return licenses;
    return licenses
      .map((l) => ({ ...l, packages: l.packages.filter((p) => p.toLowerCase().includes(q)) }))
      .filter((l) => l.packages.length > 0 || l.name.toLowerCase().includes(q));
  }, [licenses, filter]);
  const total = licenses?.reduce((n, l) => n + l.packages.length, 0) ?? 0;

  return (
    <Modal title="Drittanbieter-Lizenzen" onClose={onClose} wide>
      <p className="hint">
        VoiceChat enthält {total || "viele"} Bibliotheken anderer Projekte. Ihre Lizenzen und Urheberrechtshinweise
        stehen hier; ein Klick zeigt Pakete und Lizenztext.
      </p>
      <input placeholder="Paket oder Lizenz suchen …" value={filter} onChange={(e) => setFilter(e.target.value)} />
      {failed && <p className="error">Die Lizenzliste fehlt in dieser Version.</p>}
      {!licenses && !failed && <p className="hint">Lade …</p>}
      <div className="license-list">
        {shown.map((l, i) => (
          <details key={`${l.id}-${i}`}>
            <summary>
              <strong>{l.name}</strong>
              <span className="hint">
                {" "}
                · {l.packages.length} {l.packages.length === 1 ? "Paket" : "Pakete"}
              </span>
            </summary>
            <p className="license-packages">{l.packages.join(", ")}</p>
            <pre className="license-text">{l.text}</pre>
          </details>
        ))}
      </div>
      <div className="actions">
        <span className="grow" />
        <button className="primary" onClick={onClose}>
          Schließen
        </button>
      </div>
    </Modal>
  );
}
