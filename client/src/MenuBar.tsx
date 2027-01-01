// Classic menu bar: click opens a menu, moving to the next title switches.
import { useEffect, useState } from "react";
import { MenuEntries, type MenuItem } from "./ContextMenu";

export interface Menu {
  label: string;
  items: MenuItem[];
}

export function MenuBar({ menus, initialOpen = null }: { menus: Menu[]; initialOpen?: number | null }) {
  const [open, setOpen] = useState<number | null>(initialOpen);

  useEffect(() => {
    if (open === null) return;
    const close = () => setOpen(null);
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && close();
    window.addEventListener("mousedown", close);
    window.addEventListener("keydown", onKey);
    window.addEventListener("blur", close);
    return () => {
      window.removeEventListener("mousedown", close);
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("blur", close);
    };
  }, [open]);

  return (
    <nav className="menubar" role="menubar" onMouseDown={(e) => e.stopPropagation()}>
      {menus.map((m, i) => (
        <div key={m.label} className="menubar-item">
          <button
            className={open === i ? "open" : undefined}
            aria-haspopup="menu"
            aria-expanded={open === i}
            onClick={() => setOpen(open === i ? null : i)}
            onMouseEnter={() => open !== null && setOpen(i)}
          >
            {m.label}
          </button>
          {open === i && (
            <ul className="menu dropdown" role="menu">
              <MenuEntries items={m.items} onClose={() => setOpen(null)} />
            </ul>
          )}
        </div>
      ))}
    </nav>
  );
}
