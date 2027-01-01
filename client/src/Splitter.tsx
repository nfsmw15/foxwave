// The draggable border between the info panel and the chat.
import { useState } from "react";

const KEY = "info-share";
const DEFAULT = 0.45;
const clamp = (x: number) => Math.min(0.8, Math.max(0.15, x));

/** Share of the height above the chat; remembered on this computer. */
export function useInfoShare(): [number, (x: number) => void] {
  const [share, setShare] = useState(() => clamp(Number(localStorage.getItem(KEY)) || DEFAULT));
  return [
    share,
    (x) => {
      const next = clamp(x);
      setShare(next);
      localStorage.setItem(KEY, String(next));
    },
  ];
}

export function Splitter(p: { onChange: (share: number) => void }) {
  return (
    <div
      className="splitter"
      title="Ziehen ändert die Höhe, Doppelklick stellt sie zurück"
      onPointerDown={(e) => e.currentTarget.setPointerCapture(e.pointerId)}
      onPointerMove={(e) => {
        if (!e.currentTarget.hasPointerCapture(e.pointerId)) return;
        const r = e.currentTarget.parentElement!.getBoundingClientRect();
        p.onChange((e.clientY - r.top) / r.height);
      }}
      onDoubleClick={() => p.onChange(DEFAULT)}
    />
  );
}
