// Theme, text size and chat layout from the settings, applied to the page.
import type { Settings } from "./api";

let systemQuery: MediaQueryList | null = null;
let current: Settings | null = null;

function apply() {
  if (!current) return;
  const dark = current.theme === "system" ? !(systemQuery?.matches ?? false) : current.theme !== "light";
  document.documentElement.dataset.theme = dark ? "dark" : "light";
  // Sizes in the stylesheet are in px, so the whole page is scaled.
  document.documentElement.style.setProperty("zoom", String(current.font_scale || 1));
}

/** Call whenever the settings change (main window and dialog windows). */
export function applyAppearance(settings: Settings) {
  current = settings;
  if (!systemQuery && typeof window.matchMedia === "function") {
    systemQuery = window.matchMedia("(prefers-color-scheme: light)");
    systemQuery.addEventListener("change", apply);
  }
  apply();
}
