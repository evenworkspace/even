import { describe, it, expect } from "vitest";
import {
  addBookmark,
  removeBookmark,
  toggleBookmark,
  isBookmarked,
  importBookmarks,
  dropWorkspaceBookmarks,
} from "@/lib/bookmarks";

// The module caches its store at import; use a fresh workspace id per test so
// cases are isolated from each other regardless of that shared cache.
let n = 0;
const freshWs = () => `ws-bm-${++n}`;

describe("addBookmark / isBookmarked", () => {
  it("adds a page and reports it bookmarked", () => {
    const ws = freshWs();
    expect(isBookmarked(ws, "https://a.com/")).toBe(false);
    addBookmark(ws, "https://a.com/", "A");
    expect(isBookmarked(ws, "https://a.com/")).toBe(true);
  });

  it("ignores duplicates and non-http(s) / blank urls", () => {
    const ws = freshWs();
    addBookmark(ws, "https://a.com/", "A");
    addBookmark(ws, "https://a.com/", "A again"); // dupe
    addBookmark(ws, "about:blank", "blank");
    addBookmark(ws, "ftp://x/y", "ftp");
    addBookmark(ws, "", "empty");
    expect(isBookmarked(ws, "https://a.com/")).toBe(true);
    expect(isBookmarked(ws, "about:blank")).toBe(false);
    expect(isBookmarked(ws, "ftp://x/y")).toBe(false);
  });
});

describe("removeBookmark / toggleBookmark", () => {
  it("removes an existing bookmark", () => {
    const ws = freshWs();
    addBookmark(ws, "https://a.com/", "A");
    removeBookmark(ws, "https://a.com/");
    expect(isBookmarked(ws, "https://a.com/")).toBe(false);
  });

  it("toggles on and off", () => {
    const ws = freshWs();
    toggleBookmark(ws, "https://a.com/", "A");
    expect(isBookmarked(ws, "https://a.com/")).toBe(true);
    toggleBookmark(ws, "https://a.com/", "A");
    expect(isBookmarked(ws, "https://a.com/")).toBe(false);
  });
});

describe("importBookmarks", () => {
  it("bulk-adds, skipping dupes and non-http entries", () => {
    const ws = freshWs();
    addBookmark(ws, "https://keep.com/", "keep");
    importBookmarks(ws, [
      { url: "https://keep.com/", title: "dup" }, // already present
      { url: "https://new1.com/", title: "n1" },
      { url: "https://new2.com/" },
      { url: "chrome://settings" }, // non-http, skipped
    ]);
    expect(isBookmarked(ws, "https://new1.com/")).toBe(true);
    expect(isBookmarked(ws, "https://new2.com/")).toBe(true);
    expect(isBookmarked(ws, "chrome://settings")).toBe(false);
  });
});

describe("workspace scoping", () => {
  it("keeps bookmarks separate per workspace and drops a workspace cleanly", () => {
    const a = freshWs();
    const b = freshWs();
    addBookmark(a, "https://only-a.com/", "a");
    expect(isBookmarked(b, "https://only-a.com/")).toBe(false);
    dropWorkspaceBookmarks(a);
    expect(isBookmarked(a, "https://only-a.com/")).toBe(false);
  });
});
