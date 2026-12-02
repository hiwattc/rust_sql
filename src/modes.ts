// Which main screen is shown: the SQL workspace, reports or artifacts (titlebar buttons).
import { emit } from "./state";

export type Mode = "sql" | "report" | "artifact";

const screens = new Map<Mode, { el: HTMLElement; onShow?: () => void }>();
let current: Mode = "sql";

export function registerMode(mode: Mode, el: HTMLElement, onShow?: () => void) {
  screens.set(mode, { el, onShow });
  el.style.display = mode === current ? "" : "none";
}

export function currentMode(): Mode {
  return current;
}

/** Shows `mode`; asking for the mode already shown goes back to SQL (a toggle button). */
export function setMode(mode: Mode, toggle = false) {
  const next = toggle && mode === current ? "sql" : mode;
  current = next;
  for (const [m, s] of screens) s.el.style.display = m === next ? "" : "none";
  emit("mode");
  screens.get(next)?.onShow?.();
}
