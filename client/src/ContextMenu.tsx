export type MenuItem =
  | {
      label: string;
      action: () => void;
      disabled?: boolean;
      danger?: boolean;
      /** Shows a check mark (for on/off entries). */
      checked?: boolean;
      /** Keyboard hint shown on the right. */
      hint?: string;
    }
  | { separator: true }
  /** A title line (e.g. a favorites folder), not clickable. */
  | { header: string };

export function MenuEntries(p: { items: MenuItem[]; onClose: () => void }) {
  return (
    <>
      {p.items.map((item, i) =>
        "separator" in item ? (
          <li key={`sep${i}`} className="menu-sep" role="separator" />
        ) : "header" in item ? (
          <li key={`h${i}`} className="menu-header">
            {item.header}
          </li>
        ) : (
          <li key={item.label}>
            <button
              className={item.danger ? "danger" : undefined}
              disabled={item.disabled}
              role={item.checked === undefined ? "menuitem" : "menuitemcheckbox"}
              aria-checked={item.checked}
              onClick={() => {
                p.onClose();
                item.action();
              }}
            >
              <span className="menu-check">{item.checked ? "✓" : ""}</span>
              <span className="menu-label">{item.label}</span>
              {item.hint && <span className="menu-hint">{item.hint}</span>}
            </button>
          </li>
        ),
      )}
    </>
  );
}

export function ContextMenu(p: { x: number; y: number; items: MenuItem[]; onClose: () => void }) {
  // Keep the menu inside the window.
  const x = Math.min(p.x, window.innerWidth - 250);
  const y = Math.max(4, Math.min(p.y, window.innerHeight - p.items.length * 32 - 12));
  return (
    <ul className="menu" role="menu" style={{ left: x, top: y, maxHeight: window.innerHeight - y - 4, overflowY: "auto" }} onClick={(e) => e.stopPropagation()}>
      <MenuEntries items={p.items} onClose={p.onClose} />
    </ul>
  );
}
