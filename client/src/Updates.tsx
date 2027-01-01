// New versions: the strip in the main window and the window that installs them.
import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, errorText, type UpdateStatus } from "./api";
import { CloseActions, Modal } from "./Dialogs";

const RELEASES = "https://github.com/nfsmw15/foxwave/releases";

/** The state of the update search, kept current. */
export function useUpdateStatus(): UpdateStatus | null {
  const [status, setStatus] = useState<UpdateStatus | null>(null);
  useEffect(() => {
    let cancelled = false;
    let off: (() => void) | undefined;
    listen<UpdateStatus>("update-status", (e) => setStatus(e.payload)).then((u) => (cancelled ? u() : (off = u)));
    api.updateStatus().then((s) => !cancelled && setStatus((old) => old ?? s), () => {});
    return () => {
      cancelled = true;
      off?.();
    };
  }, []);
  return status;
}

/** Compares versions like "1.0.0-beta.2"; a finished version is newer than its betas. */
export function isNewer(a: string, b: string): boolean {
  const parse = (v: string) => {
    const m = /^(\d+)\.(\d+)\.(\d+)(?:-[a-z]+\.?(\d+)?)?$/.exec(v);
    return m && [Number(m[1]), Number(m[2]), Number(m[3]), v.includes("-") ? Number(m[4] ?? 0) : Infinity];
  };
  const [x, y] = [parse(a), parse(b)];
  if (!x || !y) return false;
  const i = x.findIndex((n, k) => n !== y[k]);
  return i >= 0 && x[i] > y[i];
}

const DISMISSED_SERVER = "dismissed-server-update";

/** Strip above the status bar: a new client, or an outdated server of our own. */
export function UpdateBar({ status, server }: {
  status: UpdateStatus | null;
  /** The server in front, if we are the one who runs it. */
  server: { address: string; name: string; version: string } | null;
}) {
  const [later, setLater] = useState<string | null>(null);
  const [laterServer, setLaterServer] = useState(() => localStorage.getItem(DISMISSED_SERVER));
  if (!status) return null;
  if (status.available && status.latest && later !== status.latest) {
    return (
      <div className="update-bar" role="status">
        <span className="grow">Foxwave {status.latest} ist verfügbar.</span>
        <button className="small primary" onClick={() => api.openWindow("update")}>
          Ansehen …
        </button>
        <button className="small" onClick={() => setLater(status.latest)}>
          Später
        </button>
      </div>
    );
  }
  const newest = status.latest && isNewer(status.latest, status.current) ? status.latest : status.current;
  if (server?.version && isNewer(newest, server.version)) {
    const key = `${server.address} ${newest}`;
    if (laterServer === key) return null;
    return (
      <div className="update-bar" role="status">
        <span className="grow">
          Auf deinem Server „{server.name}“ läuft noch Version {server.version}, aktuell ist {newest}.
        </span>
        <button
          className="small primary"
          onClick={() => api.openLink("https://github.com/nfsmw15/foxwave/blob/main/docs/BETRIEB.md")}
        >
          Anleitung
        </button>
        <button
          className="small"
          onClick={() => {
            localStorage.setItem(DISMISSED_SERVER, key);
            setLaterServer(key);
          }}
        >
          Ausblenden
        </button>
      </div>
    );
  }
  return null;
}

export function UpdateDialog({ connected, onClose }: { connected: boolean; onClose: () => void }) {
  const status = useUpdateStatus();
  const [error, setError] = useState<string | null>(null);
  const run = (p: Promise<unknown>) => {
    setError(null);
    p.catch((e) => setError(errorText(e)));
  };
  // Opened by hand: look right away unless something was already found.
  useEffect(() => {
    api.updateStatus().then((s) => {
      if (!s.available && s.phase === "idle") run(api.updateCheck());
    }, () => {});
  }, []);
  if (!status) return null;
  const busy = status.phase !== "idle";
  const problem = error ?? status.error;
  return (
    <Modal title="Updates" onClose={onClose}>
      {status.available ? (
        <p>
          <strong>Foxwave {status.latest}</strong> ist verfügbar. Du hast {status.current}.
        </p>
      ) : status.phase === "checking" ? (
        <p>Suche nach Updates …</p>
      ) : status.latest ? (
        <p>Foxwave {status.current} ist aktuell.</p>
      ) : (
        <p>Du hast Foxwave {status.current}.</p>
      )}
      {status.available && status.notes && <div className="update-notes">{status.notes}</div>}
      {status.phase === "downloading" && (
        <p>
          Wird heruntergeladen … {status.progress !== null && `${status.progress} %`}
          <progress className="update-progress" max={100} value={status.progress ?? undefined} />
        </p>
      )}
      {status.phase === "installing" && <p>Wird installiert … Danach startet Foxwave neu.</p>}
      {problem && <p className="error">{problem}</p>}
      {status.available && !busy && status.installable && (
        <p className="hint">
          Foxwave startet danach neu{connected && ". Deine Verbindung wird dabei kurz getrennt"}.
        </p>
      )}
      <div className="actions">
        <button onClick={() => run(api.openLink(RELEASES))}>Alle Versionen</button>
        <span className="grow" />
        {!status.available && (
          <button disabled={busy} onClick={() => run(api.updateCheck())}>
            Erneut suchen
          </button>
        )}
        {status.available && status.installable && (
          <button className="primary" disabled={busy} onClick={() => run(api.updateInstall())}>
            Jetzt aktualisieren
          </button>
        )}
      </div>
      <CloseActions onClose={onClose} />
    </Modal>
  );
}
