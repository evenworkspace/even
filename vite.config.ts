import { defineConfig, loadEnv } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { fileURLToPath, URL } from "node:url";

// @ts-expect-error process is a nodejs global
const host = process.env.TAURI_DEV_HOST;

// https://vite.dev/config/
export default defineConfig(async ({ mode }) => {
  // The Sentry DSN is a public client key, baked into the bundle. Read it from
  // process.env (CI release secret) first, then a local gitignored .env.
  const fileEnv = loadEnv(mode, process.cwd(), "");
  // @ts-expect-error process is a nodejs global
  const sentryDsn = process.env.EVEN_SENTRY_DSN || fileEnv.EVEN_SENTRY_DSN || "";
  // @ts-expect-error process is a nodejs global
  const appVersion = process.env.npm_package_version || fileEnv.npm_package_version || "";
  return {
  plugins: [react(), tailwindcss()],

  define: {
    "import.meta.env.EVEN_SENTRY_DSN": JSON.stringify(sentryDsn),
    "import.meta.env.EVEN_APP_VERSION": JSON.stringify(appVersion),
  },

  resolve: {
    alias: {
      "@": fileURLToPath(new URL("./src", import.meta.url)),
    },
  },

  build: {
    // Split rarely-changing vendor code (React, Radix, icons) out of the app
    // chunk. It parses in parallel, and stays cached across releases (the app
    // chunk changes every release, the vendor chunk rarely does), so updates
    // download + warm-start faster. Shiki's language grammars are already
    // on-demand chunks (see code-block.tsx). Behavior is unchanged — same
    // modules, just grouped into separate files.
    rollupOptions: {
      output: {
        manualChunks(id: string) {
          // Only pull SPECIFIC, always-eager vendor libs into shared chunks.
          // Crucially, do NOT use a catch-all `return "vendor"` — that would
          // drag shiki's ~10MB of individually code-split language grammars
          // (dynamically imported in code-block.tsx) into one eager chunk,
          // loading every grammar at startup. Returning undefined lets Vite keep
          // its default on-demand splitting for everything else.
          if (/[\\/]node_modules[\\/](react|react-dom|scheduler)[\\/]/.test(id))
            return "vendor-react";
          if (/[\\/]node_modules[\\/](@radix-ui|lucide-react|class-variance-authority|clsx|tailwind-merge)[\\/]/.test(id))
            return "vendor-ui";
          return undefined;
        },
      },
    },
  },

  // Vite options tailored for Tauri development and only applied in `tauri dev` or `tauri build`
  //
  // 1. prevent Vite from obscuring rust errors
  clearScreen: false,
  // 2. tauri expects a fixed port, fail if that port is not available
  server: {
    port: 1420,
    strictPort: true,
    host: host || false,
    hmr: host
      ? {
          protocol: "ws",
          host,
          port: 1421,
        }
      : undefined,
    watch: {
      // 3. tell Vite to ignore watching `src-tauri`
      ignored: ["**/src-tauri/**"],
    },
  },
  };
});
