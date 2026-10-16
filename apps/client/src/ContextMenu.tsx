export interface MenuItem {
  label: string;
  action: () => void;
  disabled?: boolean;
  danger?: boolean;
}

export function ContextMenu(p: { x: number; y: number; items: MenuItem[]; onClose: () => void }) {
  // Keep the menu inside the window.
  const x = Math.min(p.x, window.innerWidth - 230);
  const y = Math.min(p.y, window.innerHeight - p.items.length * 32 - 12);
  return (
    <ul className="menu" style={{ left: x, top: y }} onClick={(e) => e.stopPropagation()}>
      {p.items.map((item) => (
        <li key={item.label}>
          <button
            className={item.danger ? "danger" : undefined}
            disabled={item.disabled}
            onClick={() => {
              p.onClose();
              item.action();
            }}
          >
            {item.label}
          </button>
        </li>
      ))}
    </ul>
  );
}
