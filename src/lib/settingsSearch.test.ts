import { expect, it } from "vitest";
import { findSettings } from "./settingsSearch";

const groups = [
  { label: "Appearance", rows: [{ title: "Themes", about: "Colours and fonts", words: "colors" }, { title: "Text size", about: "Bigger or smaller", words: "zoom" }] },
  { label: "Privacy and security", rows: [{ title: "Vault", about: "Cards, codes and logins", words: "password" }] },
];
const titles = (q: string) => findSettings(groups, q).flatMap((g) => g.rows.map((r) => r.title));

it("finds a setting by its name, its description or another word for it", () => {
  expect(titles("theme")).toEqual(["Themes"]);
  expect(titles("ZOOM")).toEqual(["Text size"]);
  expect(titles("password")).toEqual(["Vault"]);
  expect(titles("logins cards")).toEqual(["Vault"]);
  expect(titles("appearance")).toEqual(["Themes", "Text size"]);
  expect(titles("nothing like it")).toEqual([]);
  expect(titles("  ")).toEqual([]);
});
