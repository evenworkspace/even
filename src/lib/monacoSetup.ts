import { loader } from "@monaco-editor/react";

// Point @monaco-editor/react at a LOCALLY-BUNDLED Monaco instead of its default
// jsdelivr CDN, so the code editor works in a fully air-gapped or strict-proxy
// enterprise (where the CDN fetch fails). Monaco + its language workers are
// pulled via dynamic import, so they stay in their own lazy chunk — loaded only
// when the editor first opens, never at app startup.
//
// Safety: this only *upgrades* the source. `loader.config({ monaco })` must land
// before @monaco-editor/react initializes on the first <Editor> mount. Starting
// it at editor-module load (see CodeView) wins that race in practice, since
// opening a file takes far longer than resolving a local chunk. If it ever loses
// the race, @monaco-editor/react simply falls back to the CDN — i.e. today's
// behavior — so there is no regression, only an offline improvement.

let started: Promise<void> | null = null;

export function setupLocalMonaco(): Promise<void> {
  if (started) return started;
  started = (async () => {
    const [monaco, editorWorker, jsonWorker, cssWorker, htmlWorker, tsWorker] = await Promise.all([
      import("monaco-editor"),
      import("monaco-editor/esm/vs/editor/editor.worker?worker"),
      import("monaco-editor/esm/vs/language/json/json.worker?worker"),
      import("monaco-editor/esm/vs/language/css/css.worker?worker"),
      import("monaco-editor/esm/vs/language/html/html.worker?worker"),
      import("monaco-editor/esm/vs/language/typescript/ts.worker?worker"),
    ]);
    // Monaco spins up a web worker per language service; hand it the Vite-built
    // worker for each label (falling back to the generic editor worker).
    (self as unknown as { MonacoEnvironment: unknown }).MonacoEnvironment = {
      getWorker(_workerId: string, label: string) {
        switch (label) {
          case "json":
            return new jsonWorker.default();
          case "css":
          case "scss":
          case "less":
            return new cssWorker.default();
          case "html":
          case "handlebars":
          case "razor":
            return new htmlWorker.default();
          case "typescript":
          case "javascript":
            return new tsWorker.default();
          default:
            return new editorWorker.default();
        }
      },
    };
    loader.config({ monaco });
  })();
  return started;
}
