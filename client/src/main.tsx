import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { PAGE_HANDLES_DROPS } from "./api";
import App from "./App";
import { DialogWindow, windowRoute } from "./DialogWindow";
import "./styles.css";

// No browser context menu ("Neu laden", "Untersuchen", …): the app has its own
// menus. Kept only where it helps: in text fields (paste) and on selected text (copy).
document.addEventListener("contextmenu", (e) => {
  const target = e.target as HTMLElement | null;
  const editable = target?.closest("input, textarea, [contenteditable='true']");
  const hasSelection = (window.getSelection()?.toString() ?? "").length > 0;
  if (!editable && !hasSelection) e.preventDefault();
});

// Where the page handles drops itself, a file dropped anywhere would replace
// the app with that file.
if (PAGE_HANDLES_DROPS)
  for (const type of ["dragover", "drop"] as const)
    window.addEventListener(type, (e) => {
      if (e.dataTransfer?.types.includes("Files")) e.preventDefault();
    });

// Dialog windows load the same page with `#window=…` in the URL.
const route = windowRoute();
createRoot(document.getElementById("root")!).render(
  <StrictMode>{route ? <DialogWindow kind={route.kind} params={route.params} /> : <App />}</StrictMode>,
);
