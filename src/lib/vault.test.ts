import { describe, expect, it } from "vitest";
import { brandOf, cardProblem, formatCardNumber, formatMinor, guidedBox, limitsSummary, luhnOk, parseExpiry, saveUnlocked, toMinor, UNLOCK_AGAIN, unlockVerb } from "./vault";

describe("guided fill", () => {
  const box = { id: "x", site: "https://pay.example", known: true, looksLike: null, refused: null };

  it("names the site of the box before anything is filled", () => {
    expect(guidedBox({ picked: null, stepName: "card number" }).text).toBe("Click the box for the card number on the page.");
    const ok = guidedBox({ picked: box, stepName: "card number" });
    expect(ok).toEqual({ text: "That box belongs to https://pay.example. Fill the card number there?", warn: "", button: "Fill the card number" });
  });

  it("warns about a site Even does not know, and never offers a refused box", () => {
    const unknown = guidedBox({ picked: { ...box, known: false, looksLike: "security code" }, stepName: "card number" });
    expect(unknown.warn).toContain("Even does not know https://pay.example");
    expect(unknown.warn).toContain("looks like the box for the security code");
    const no = guidedBox({ picked: { ...box, known: false, refused: "This box is not on a secure (https) page." }, stepName: "card number" });
    expect(no.button).toBe("");
    expect(no.warn).toContain("not on a secure");
  });
});

describe("vault card helpers", () => {
  it("checks Luhn and detects brands", () => {
    expect(luhnOk("4242424242424242")).toBe(true);
    expect(luhnOk("4242424242424241")).toBe(false);
    expect(brandOf("4242424242424242")).toBe("visa");
    expect(brandOf("5555555555554444")).toBe("mastercard");
    expect(brandOf("378282246310005")).toBe("amex");
    expect(brandOf("6011111111111117")).toBe("discover");
  });

  it("formats numbers the way cards print them", () => {
    expect(formatCardNumber("4242424242424242")).toBe("4242 4242 4242 4242");
    expect(formatCardNumber("378282246310005")).toBe("3782 822463 10005");
    expect(formatCardNumber("4242-42")).toBe("4242 42");
  });

  it("parses expiry and explains problems", () => {
    expect(parseExpiry("12/30")).toEqual([12, 2030]);
    expect(parseExpiry("1230")).toEqual([12, 2030]);
    expect(parseExpiry("13/30")).toBeNull();
    const now = new Date(2026, 11, 10);
    expect(cardProblem("4242 4242 4242 4242", "12/30", "123", now)).toBeNull();
    expect(cardProblem("4242 4242 4242 4241", "12/30", "123", now)).toMatch(/not valid/);
    expect(cardProblem("4242 4242 4242 4242", "11/26", "123", now)).toMatch(/expired/);
    expect(cardProblem("378282246310005", "12/30", "123", now)).toMatch(/4 digits/);
  });

  it("converts money to minor units like the backend", () => {
    expect(toMinor("49.99", "USD")).toBe(4999);
    expect(toMinor("1,500", "JPY")).toBe(1500);
    expect(toMinor("", "USD")).toBeNull();
    expect(Number.isNaN(toMinor("4.999", "USD"))).toBe(true);
    expect(formatMinor(4999, "USD")).toBe("49.99 USD");
    expect(
      limitsSummary({ allowedSites: ["a.com"], maxPerUse: 5000, monthlyCap: null, currency: "USD", oneTime: false, alwaysAsk: true })
    ).toBe("Asks before use · only a.com · max 50.00 USD per use");
  });
});

describe("unlockVerb", () => {
  it("names the unlock each OS uses", () => {
    expect(unlockVerb({ unlockMethod: "touchId", unlockLabel: "Touch ID" })).toBe("Unlock with Touch ID");
    expect(unlockVerb({ unlockMethod: "windowsHello", unlockLabel: "Windows Hello" })).toBe("Unlock with Windows Hello");
    expect(unlockVerb({ unlockMethod: "systemPassword", unlockLabel: "your system password" })).toBe(
      "Unlock with system password"
    );
    expect(unlockVerb({ unlockMethod: "passphrase", unlockLabel: "your Even passphrase" })).toBe("Unlock with passphrase");
    expect(unlockVerb(null)).toBe("Unlock");
  });
});

describe("saveUnlocked (card form saves after the 2-minute unlock ran out)", () => {
  it("confirms again, then saves", async () => {
    const calls: string[] = [];
    const ok = await saveUnlocked(
      async () => (calls.push("unlock"), true),
      async () => void calls.push("save"),
    );
    expect(ok).toBe(true);
    expect(calls).toEqual(["unlock", "save"]);
  });

  it("does not save when the confirm is cancelled", async () => {
    let saved = false;
    const ok = await saveUnlocked(async () => false, async () => void (saved = true));
    expect(ok).toBe(false);
    expect(saved).toBe(false);
    expect(UNLOCK_AGAIN).toMatch(/kept/);
  });

  it("passes save errors through", async () => {
    await expect(saveUnlocked(async () => true, async () => Promise.reject(new Error("bad number")))).rejects.toThrow("bad number");
  });
});
