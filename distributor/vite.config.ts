import { fileURLToPath } from "node:url";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// The Distributor's own Vite root (distributor/), built into distributor/dist, which
// src-tauri/crates/pz13p-distributor/tauri.conf.json embeds. Port 1430 so it never collides
// with the launcher's 1420. Tests run from the repository root's Vitest config.
export default defineConfig({
  root: fileURLToPath(new URL(".", import.meta.url)),
  plugins: [react()],
  clearScreen: false,
  build: {
    outDir: "dist",
    emptyOutDir: true,
  },
  server: {
    port: 1430,
    strictPort: true,
    watch: {
      ignored: ["**/src-tauri/**"],
    },
  },
});
