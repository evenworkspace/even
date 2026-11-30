import { defineConfig } from "vitest/config";
import { fileURLToPath, URL } from "node:url";

// Vitest config kept separate from vite.config.ts so the Tauri dev-server /
// bundler settings don't apply to tests. Pure-logic unit tests run in a node
// environment (no jsdom needed); the `@` alias mirrors the app.
export default defineConfig({
  resolve: {
    alias: {
      "@": fileURLToPath(new URL("./src", import.meta.url)),
    },
  },
  test: {
    environment: "node",
    include: ["src/**/*.test.ts", "even-browser/**/*.test.mjs"],
    // Provides in-memory localStorage + a stub window for storage-backed
    // modules (history, bookmarks) without a full DOM environment.
    setupFiles: ["./src/test-setup.ts"],
  },
});
