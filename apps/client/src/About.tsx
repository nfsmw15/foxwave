// Help menu: about, the project's license and third-party licenses.
import { useEffect, useMemo, useState } from "react";
import { getVersion } from "@tauri-apps/api/app";
import { Modal } from "./Dialogs";

const COPYRIGHT = "Copyright © 2026 nfsmw15";

export function AboutDialog({
  onClose,
  onLicense,
  server,
}: {
  onClose: () => void;
  onLicense: () => void;
  /** The server of the tab in front, if connected. */
  server: { name: string; version: string } | null;
}) {
  const [version, setVersion] = useState<string | null>(null);
  useEffect(() => {
    getVersion().then(setVersion, () => setVersion(null));
  }, []);
  return (
    <Modal title="Über VoiceChat" onClose={onClose}>
      <dl className="profile-facts">
        <dt>Client</dt>
        <dd>VoiceChat {version ?? "?"}</dd>
        <dt>Server</dt>
        <dd>
          {server ? (
            <>
              {server.version || "unbekannt"}
              {version && server.version && server.version !== version && (
                <span className="hint"> (anders als der Client)</span>
              )}
              <span className="hint"> – {server.name}</span>
            </>
          ) : (
            "nicht verbunden"
          )}
        </dd>
      </dl>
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

/** All texts of one license kind (e.g. every MIT notice). */
interface LicenseKind {
  id: string;
  name: string;
  texts: ThirdPartyLicense[];
  count: number;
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
  const kinds = useMemo(() => {
    const q = filter.trim().toLowerCase();
    const byId = new Map<string, LicenseKind>();
    for (const l of licenses ?? []) {
      const packages = q && !l.name.toLowerCase().includes(q) ? l.packages.filter((p) => p.toLowerCase().includes(q)) : l.packages;
      if (packages.length === 0) continue;
      const kind = byId.get(l.id) ?? { id: l.id, name: l.name, texts: [], count: 0 };
      kind.texts.push({ ...l, packages });
      kind.count += packages.length;
      byId.set(l.id, kind);
    }
    return [...byId.values()].sort((a, b) => b.count - a.count);
  }, [licenses, filter]);
  const total = licenses?.reduce((n, l) => n + l.packages.length, 0) ?? 0;

  return (
    <Modal title="Drittanbieter-Lizenzen" onClose={onClose} wide>
      <p className="hint">
        VoiceChat enthält {total || "viele"} Bibliotheken anderer Projekte unter {kinds.length || "mehreren"}{" "}
        Lizenzarten. Jedes Projekt hat einen eigenen Urheberrechtshinweis, der mitgeliefert werden muss; deshalb steht
        unter einer Lizenzart jeder Hinweis einzeln.
      </p>
      <input placeholder="Paket oder Lizenz suchen …" value={filter} onChange={(e) => setFilter(e.target.value)} />
      {failed && <p className="error">Die Lizenzliste fehlt in dieser Version.</p>}
      {!licenses && !failed && <p className="hint">Lade …</p>}
      <div className="license-list">
        {kinds.map((k) => (
          <details key={k.id} open={!!filter.trim() && kinds.length === 1}>
            <summary>
              <strong>{k.name}</strong>
              <span className="hint">
                {" "}
                · {k.count} {k.count === 1 ? "Paket" : "Pakete"}
              </span>
            </summary>
            <div className="license-kind">
              {k.texts.map((t, i) => (
                <details key={i} className="license-notice">
                  <summary>{t.packages.join(", ")}</summary>
                  <pre className="license-text">{t.text}</pre>
                </details>
              ))}
            </div>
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
