import { describe, expect, it, vi } from "vitest";
import { lastRawError, plainError } from "./plainError";

vi.spyOn(console, "warn").mockImplementation(() => {});

describe("plainError", () => {
  it("explains the machine errors people actually hit", () => {
    const says: [unknown, RegExp][] = [
      ["https://even.dev/api/agents: Dns Failed: resolve dns name", /reach the internet/],
      [new TypeError("Failed to fetch"), /reach the internet/],
      ["http://localhost:5005/x: Connection refused (os error 61)", /not running on this computer/],
      ["write theme: No space left on device (os error 28)", /disk is full/],
      ["Permission denied (os error 13)", /not allowed/],
      ["No such file or directory (os error 2)", /no longer there/],
      ["https://even.dev/api/x returned 503: <html>", /having trouble/],
      ["Cannot connect to the Docker daemon at unix:///var/run/docker.sock", /Docker is not running/],
      ["fatal: not a git repository (or any of the parent directories): .git", /not a git repository yet/],
    ];
    for (const [e, want] of says) expect(plainError(e)).toMatch(want);
  });

  it("hides what only a developer can read, and keeps it for feedback", () => {
    for (const e of [
      new TypeError("undefined is not an object (evaluating 'a.b')"),
      "expected value at line 1 column 1",
      "called `Result::unwrap()` on an `Err` value",
      "missing 'id'",
      '{"code":12}',
      {},
      "",
    ]) {
      expect(plainError(e)).toMatch(/^Something went wrong\./);
    }
    plainError("thread 'main' panicked at src/x.rs:10");
    expect(lastRawError()?.text).toContain("panicked");
  });

  it("leaves real sentences alone, only tidied", () => {
    expect(plainError("that code is gone")).toBe("That code is gone.");
    expect(plainError("Error: Give the folder a name.")).toBe("Give the folder a name.");
    expect(plainError("“My app” already exists here.")).toBe("“My app” already exists here.");
    expect(plainError("`codex` is not installed or not on your PATH")).toBe("`codex` is not installed or not on your PATH.");
    expect(plainError("that folder has 401 files")).toBe("That folder has 401 files.");
    const hook = "eslint found 2 problems\n  a.ts: unused x";
    expect(plainError(hook)).toBe("Eslint found 2 problems\n  a.ts: unused x");
  });
});
