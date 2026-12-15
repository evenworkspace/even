import { describe, expect, it } from "vitest";
import { ANYWHERE, folderLabel, toggleGroup, toRequest, type HelperPerms } from "./helperPerms";

const edit: HelperPerms = {
  preset: "edit",
  read: ["/work/acme"],
  write: ["/work/acme"],
  network: true,
  shell: true,
  tools: ["browser", "memory", "llms"],
};

describe("helper permissions", () => {
  it("round-trips a set into a request that reproduces it, with one change", () => {
    const r = toRequest(edit, { network: false });
    expect(r).toEqual({ ...edit, preset: "edit", network: false });
    // "custom" is not a preset the backend accepts; the explicit fields carry it.
    expect(toRequest({ ...edit, preset: "custom" }).preset).toBe("edit");
  });

  it("toggles tool groups without duplicates", () => {
    expect(toggleGroup(["browser"], "docker")).toEqual(["browser", "docker"]);
    expect(toggleGroup(["browser", "docker"], "browser")).toEqual(["docker"]);
  });

  it("labels folders compactly", () => {
    expect(folderLabel("/work/acme", "/work/acme/")).toBe("this folder");
    expect(folderLabel(ANYWHERE, "/work/acme")).toBe("anywhere");
    expect(folderLabel("/Users/dev/notes", "/work/acme", "/Users/dev")).toBe("~/notes");
    expect(folderLabel("/srv/data", "/work/acme")).toBe("/srv/data");
  });
});
