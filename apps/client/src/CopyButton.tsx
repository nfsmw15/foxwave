import { useState } from "react";
import { api } from "./api";

/** Copies via the app (the browser clipboard API doesn't work in the Linux webview). */
export function CopyButton({ text }: { text: string }) {
  const [state, setState] = useState<"idle" | "done" | "failed">("idle");
  const copy = async () => {
    try {
      await api.copyText(text);
      setState("done");
    } catch {
      setState("failed");
    }
    setTimeout(() => setState("idle"), 2000);
  };
  return (
    <button className="small" onClick={copy}>
      {state === "done" ? "Kopiert ✓" : state === "failed" ? "Fehlgeschlagen" : "Kopieren"}
    </button>
  );
}
