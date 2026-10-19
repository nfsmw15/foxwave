import { useEffect, useState } from "react";
import { getVersion } from "@tauri-apps/api/app";
import { Modal } from "./Dialogs";

export function AboutDialog({ onClose }: { onClose: () => void }) {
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
      <div className="actions">
        <span className="grow" />
        <button className="primary" autoFocus onClick={onClose}>
          Schließen
        </button>
      </div>
    </Modal>
  );
}
