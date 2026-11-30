// Minimal browser globals for pure-logic tests that touch localStorage or a
// module-load `window.addEventListener`, without pulling in a full jsdom/
// happy-dom environment (these tests exercise logic, not the DOM).

class MemStorage implements Storage {
  private m = new Map<string, string>();
  get length() {
    return this.m.size;
  }
  clear() {
    this.m.clear();
  }
  getItem(k: string) {
    return this.m.has(k) ? this.m.get(k)! : null;
  }
  setItem(k: string, v: string) {
    this.m.set(k, String(v));
  }
  removeItem(k: string) {
    this.m.delete(k);
  }
  key(i: number) {
    return [...this.m.keys()][i] ?? null;
  }
}

// Force our deterministic in-memory store, overriding Node's experimental
// built-in `localStorage` global (which otherwise warns "localStorage is not
// available because --localstorage-file was not provided" and isn't usable).
const store = new MemStorage();
const g = globalThis as Record<string, unknown>;
Object.defineProperty(g, "localStorage", { value: store, writable: true, configurable: true });
if (!g.window) {
  Object.defineProperty(g, "window", {
    value: {
      addEventListener() {},
      removeEventListener() {},
      dispatchEvent() {
        return true;
      },
      localStorage: store,
    },
    writable: true,
    configurable: true,
  });
}
