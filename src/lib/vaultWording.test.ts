import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const read = (p: string) => readFileSync(new URL(`../../${p}`, import.meta.url), "utf8");

// Section B of the vault review: the screens must not promise more than Even does.
describe("what the Vault says about itself", () => {
  const dialog = read("src/components/VaultDialog.tsx");

  it("makes no promise Even cannot keep", () => {
    for (const p of ["src/components/VaultDialog.tsx", "src-tauri/src/ea/mod.rs", "docs/assistant-vault.md"]) {
      const text = read(p).replace(/\s+/g, " ");
      for (const claim of ["before every payment", "every payment waits", "use them without seeing them", "without seeing. Even fills"])
        expect(text.includes(claim), `${p}: "${claim}"`).toBe(false);
    }
    expect(dialog).toContain("it decides what it charges");
    expect(dialog).toContain("covers up to 3 uses");
  });

  it("does not call filling a macOS feature any more", () => {
    for (const p of ["src/components/VaultDialog.tsx", "even-browser/even-browser.mjs", "even-browser/SKILL.md", "docs/assistant-vault.md", "src-tauri/src/vault/fill.rs"])
      expect(/macOS only/i.test(read(p)), p).toBe(false);
    expect(dialog).toContain("ov.fillNote");
  });

  it("says on the screen what the system does not stop", () => {
    expect(dialog).toContain("{ov.limitsNote}");
    const doc = read("docs/assistant-vault.md").replace(/\s+/g, " ");
    expect(doc).toContain("any program running as the user can click Approve with no permission at all");
    expect(doc).not.toContain("drive the screen if it has the Accessibility permission");
    expect(doc).toContain("Programs that Even starts share the permission");
  });

  it("offers one answer for an unknown payment provider: this once, here", () => {
    const app = read("src/components/GateCards.tsx");
    const at = app.indexOf("{desk ? (");
    const buttons = app.slice(at, app.indexOf(") : card ? (", at));
    expect(at).toBeGreaterThan(0);
    expect(buttons).toContain("Approve once");
    expect(buttons).not.toContain('"session"');
    expect(buttons).not.toContain('"always"');
  });

  it("keeps the guided fill bar away from agents", () => {
    const bar = read("src/components/GuidedFillBar.tsx");
    expect(bar).toContain('data-even-private="guided-fill"');
    expect(bar).not.toContain("data-even-ui=");
  });

  it("ends the unlock when the screen closes", () => {
    expect(dialog).toContain("vault.close()");
  });

  it("keeps access and pairing screens away from agents", () => {
    expect(read("src/components/HelperPermsDialog.tsx")).toContain('data-even-private="helper-permissions"');
    expect(read("src/components/PagerDialog.tsx")).toContain('<SelectContent data-even-private="pairing">');
  });
});
