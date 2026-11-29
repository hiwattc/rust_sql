// Ten color themes. Each sets the CSS variables the whole UI (and the editor) reads.

export interface Theme {
  id: string;
  name: string;
  dark: boolean;
  c: {
    bg: string; // editor / grid background
    bg2: string; // panels, sidebar
    bg3: string; // titlebar, tab strip
    hover: string;
    border: string;
    fg: string;
    dim: string;
    accent: string;
    accentFg: string;
    sel: string;
    ok: string;
    warn: string;
    danger: string;
    mint: string; // run button
    mintFg: string;
    logo: string; // app logo (same in every theme, matches src-tauri/icons)
    logoFg: string;
    kw: string;
    str: string;
    num: string;
    com: string;
    fn: string;
    type: string;
    op: string;
  };
}

export const THEMES: Theme[] = [
  {
    id: "midnight",
    name: "Midnight",
    dark: true,
    c: { bg: "#14161c", bg2: "#1a1d25", bg3: "#101217", hover: "#252a35", border: "#2a2f3b", fg: "#d8dee9", dim: "#7c8597", accent: "#5b8cff", accentFg: "#ffffff", sel: "#2b3f6b", ok: "#3ecf8e", warn: "#f2b84b", danger: "#ff5c6c", mint: "#4fe3c1", mintFg: "#06261f", logo: "#12a07f", logoFg: "#ffffff", kw: "#7aa2ff", str: "#9ece6a", num: "#ff9e64", com: "#5c6577", fn: "#e0af68", type: "#2ac3de", op: "#89ddff" },
  },
  {
    id: "daylight",
    name: "Daylight",
    dark: false,
    c: { bg: "#ffffff", bg2: "#f5f6f8", bg3: "#eceef2", hover: "#e4e7ec", border: "#d9dde4", fg: "#1f2430", dim: "#6b7280", accent: "#2563eb", accentFg: "#ffffff", sel: "#cfe0ff", ok: "#16a34a", warn: "#c27c0e", danger: "#dc2626", mint: "#34d3ad", mintFg: "#06261f", logo: "#12a07f", logoFg: "#ffffff", kw: "#1d4ed8", str: "#15803d", num: "#c2410c", com: "#9ca3af", fn: "#9333ea", type: "#0e7490", op: "#475569" },
  },
  {
    id: "nocturne",
    name: "Nocturne",
    dark: true,
    c: { bg: "#1e1f29", bg2: "#232530", bg3: "#191a22", hover: "#2e3040", border: "#363849", fg: "#f1f1ec", dim: "#8a8fa8", accent: "#bd93f9", accentFg: "#1e1f29", sel: "#44475a", ok: "#50fa7b", warn: "#f1fa8c", danger: "#ff5555", mint: "#6ff0cf", mintFg: "#06261f", logo: "#12a07f", logoFg: "#ffffff", kw: "#ff79c6", str: "#f1fa8c", num: "#bd93f9", com: "#6272a4", fn: "#50fa7b", type: "#8be9fd", op: "#ff79c6" },
  },
  {
    id: "arctic",
    name: "Arctic",
    dark: true,
    c: { bg: "#2e3440", bg2: "#333a47", bg3: "#292e39", hover: "#3b4252", border: "#434c5e", fg: "#eceff4", dim: "#9aa3b5", accent: "#88c0d0", accentFg: "#2e3440", sel: "#434c5e", ok: "#a3be8c", warn: "#ebcb8b", danger: "#bf616a", mint: "#8fdcc4", mintFg: "#06261f", logo: "#12a07f", logoFg: "#ffffff", kw: "#81a1c1", str: "#a3be8c", num: "#b48ead", com: "#616e88", fn: "#88c0d0", type: "#8fbcbb", op: "#81a1c1" },
  },
  {
    id: "solar-dark",
    name: "Solar Dark",
    dark: true,
    c: { bg: "#002b36", bg2: "#073642", bg3: "#00252e", hover: "#0b4452", border: "#124d5c", fg: "#d3dcdc", dim: "#839496", accent: "#268bd2", accentFg: "#fdf6e3", sel: "#114b5a", ok: "#859900", warn: "#b58900", danger: "#dc322f", mint: "#3cc4b4", mintFg: "#06261f", logo: "#12a07f", logoFg: "#ffffff", kw: "#859900", str: "#2aa198", num: "#d33682", com: "#586e75", fn: "#b58900", type: "#268bd2", op: "#93a1a1" },
  },
  {
    id: "solar-light",
    name: "Solar Light",
    dark: false,
    c: { bg: "#fdf6e3", bg2: "#f5efdc", bg3: "#eee8d5", hover: "#e6dfca", border: "#ddd6c1", fg: "#3d4f56", dim: "#7b8a8f", accent: "#268bd2", accentFg: "#fdf6e3", sel: "#e3dcc6", ok: "#859900", warn: "#b58900", danger: "#dc322f", mint: "#3cc4b4", mintFg: "#06261f", logo: "#12a07f", logoFg: "#ffffff", kw: "#859900", str: "#2aa198", num: "#d33682", com: "#93a1a1", fn: "#b58900", type: "#268bd2", op: "#657b83" },
  },
  {
    id: "forest",
    name: "Forest",
    dark: true,
    c: { bg: "#151c18", bg2: "#1b241f", bg3: "#111714", hover: "#243029", border: "#2c3a32", fg: "#dbe7dd", dim: "#7f9586", accent: "#4ade80", accentFg: "#0d1a12", sel: "#24452f", ok: "#4ade80", warn: "#facc15", danger: "#f87171", mint: "#5eead4", mintFg: "#06261f", logo: "#12a07f", logoFg: "#ffffff", kw: "#86efac", str: "#fde68a", num: "#fdba74", com: "#5b7062", fn: "#7dd3fc", type: "#5eead4", op: "#a7f3d0" },
  },
  {
    id: "ocean",
    name: "Ocean",
    dark: true,
    c: { bg: "#0f1a2b", bg2: "#132036", bg3: "#0c1524", hover: "#1b2c48", border: "#203556", fg: "#d6e4f5", dim: "#7890b0", accent: "#38bdf8", accentFg: "#04121f", sel: "#1e3a66", ok: "#34d399", warn: "#fbbf24", danger: "#fb7185", mint: "#5eead4", mintFg: "#06261f", logo: "#12a07f", logoFg: "#ffffff", kw: "#60a5fa", str: "#86efac", num: "#f9a8d4", com: "#4f6688", fn: "#fcd34d", type: "#67e8f9", op: "#93c5fd" },
  },
  {
    id: "sakura",
    name: "Sakura",
    dark: false,
    c: { bg: "#fffafb", bg2: "#fcf0f3", bg3: "#f8e6eb", hover: "#f3dbe2", border: "#ecd0d8", fg: "#3b2a31", dim: "#8c6f7a", accent: "#e0548a", accentFg: "#ffffff", sel: "#fad2e0", ok: "#2f9e6e", warn: "#c47f17", danger: "#d63a4a", mint: "#4cd6b0", mintFg: "#06261f", logo: "#12a07f", logoFg: "#ffffff", kw: "#c2185b", str: "#2e7d32", num: "#8e24aa", com: "#b39aa4", fn: "#d35400", type: "#00838f", op: "#6d4c5b" },
  },
  {
    id: "ember",
    name: "Ember",
    dark: true,
    c: { bg: "#1c1714", bg2: "#231d19", bg3: "#171310", hover: "#2f2621", border: "#3a2f28", fg: "#ecdfd4", dim: "#9a8676", accent: "#fb923c", accentFg: "#1c1714", sel: "#4a3426", ok: "#a3e635", warn: "#fbbf24", danger: "#ef4444", mint: "#5eead4", mintFg: "#06261f", logo: "#12a07f", logoFg: "#ffffff", kw: "#fb923c", str: "#bef264", num: "#f472b6", com: "#6f5d50", fn: "#fcd34d", type: "#5eead4", op: "#fdba74" },
  },
];

export function themeById(id: string): Theme {
  return THEMES.find((t) => t.id === id) ?? THEMES[0];
}

export function applyTheme(id: string) {
  const t = themeById(id);
  const s = document.documentElement.style;
  for (const [k, v] of Object.entries(t.c)) {
    s.setProperty(`--${k.replace(/[A-Z]/g, (m) => "-" + m.toLowerCase())}`, v);
  }
  document.documentElement.dataset.theme = t.id;
  document.documentElement.classList.toggle("light", !t.dark);
}
