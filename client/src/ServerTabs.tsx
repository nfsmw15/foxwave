// One tab per server connection. We talk only in the tab in front.
import type { TabInfo } from "./api";
import { IconView } from "./icons";

export function ServerTabs(p: {
  tabs: TabInfo[];
  focused: number;
  /** Unread chat lines per tab. */
  unread: (id: number) => number;
  onFocus: (id: number) => void;
  onClose: (id: number) => void;
  onNew: () => void;
}) {
  return (
    <nav className="server-tabs" role="tablist">
      {p.tabs.map((t) => {
        const state = t.connection.state;
        const unread = t.id === p.focused ? 0 : p.unread(t.id);
        return (
          <div
            key={t.id}
            role="tab"
            aria-selected={t.id === p.focused}
            className={t.id === p.focused ? "server-tab active" : "server-tab"}
            title={
              state === "connected"
                ? t.id === p.focused
                  ? `${t.title} – hier sprichst du`
                  : `${t.title} – im Hintergrund (nur hören)`
                : state === "reconnecting"
                  ? `${t.title} – verbinde neu …`
                  : t.title
            }
            onClick={() => p.onFocus(t.id)}
            onAuxClick={(e) => e.button === 1 && p.onClose(t.id)}
          >
            <span className={`dot ${state === "connected" ? "online" : state === "reconnecting" ? "waiting" : ""}`} />
            <span className="icon">
              <IconView icon={t.server_icon} fallback="server" size={14} />
            </span>
            <span className="server-tab-title">{t.title}</span>
            {unread > 0 && <span className="unread">{unread}</span>}
            {p.tabs.length > 1 || state !== "disconnected" ? (
              <button
                className="server-tab-close"
                title="Tab schließen (trennt die Verbindung)"
                aria-label="Tab schließen"
                onClick={(e) => {
                  e.stopPropagation();
                  p.onClose(t.id);
                }}
              >
                ×
              </button>
            ) : null}
          </div>
        );
      })}
      <button className="server-tab-new" title="Neuer Server-Tab" aria-label="Neuer Server-Tab" onClick={p.onNew}>
        +
      </button>
    </nav>
  );
}
