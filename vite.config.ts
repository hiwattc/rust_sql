import { defineConfig } from "vite";

// Desktop app: everything is bundled (no CDN), woff2 fonts only.
const woff2Only = {
  name: "sqltree-woff2-only",
  enforce: "pre" as const,
  transform(code: string, id: string) {
    if (id.includes("@fontsource") && id.endsWith(".css")) {
      return code.replace(/,\s*url\([^)]*\.woff\)\s*format\(['"]woff['"]\)/g, "");
    }
  },
};

export default defineConfig(() => ({
  plugins: [woff2Only],
  build: { chunkSizeWarningLimit: 2500, target: "es2022" },
  clearScreen: false,
  server: {
    port: 5873,
    strictPort: true,
    watch: { ignored: ["**/src-tauri/**", "**/bridge/**"] },
  },
}));
