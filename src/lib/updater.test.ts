import { expect, it, vi } from "vitest";
vi.mock("@tauri-apps/plugin-updater", () => ({ check: vi.fn() }));
vi.mock("@tauri-apps/plugin-process", () => ({ relaunch: vi.fn() }));
import { notePoints, progressText, versionPair } from "./updater";

it("shows the numbers a person compares", () => {
  expect(versionPair("0.0.36-beta", "v0.0.39-beta")).toEqual(["0.0.36", "0.0.39"]);
  expect(versionPair("0.0.39-local.1", "0.0.39")).toEqual(["0.0.39-local.1", "0.0.39"]);
});

it("turns release notes into points, and says nothing when there are none", () => {
  expect(notePoints("Even v0.0.39-beta")).toEqual([]);
  expect(notePoints("")).toEqual([]);
  expect(notePoints("Grok joins as an agent. Even Connect reaches 1,000+ services. Plus fixes.")).toEqual(["Grok joins as an agent.", "Even Connect reaches 1,000+ services.", "Plus fixes."]);
  expect(notePoints("It works on even.dev and v2.1 too.")).toHaveLength(1);
  expect(notePoints("## New\n- **Usage** screen\n* A [link](https://x.y)\n")).toEqual(["New", "Usage screen", "A link"]);
});

it("counts the download in MB, also when the size is not known", () => {
  const mb = 1024 * 1024;
  expect(progressText({ got: 42 * mb, total: 118 * mb })).toBe("42 of 118 MB");
  expect(progressText({ got: 42 * mb, total: 0 })).toBe("42 MB so far");
});
