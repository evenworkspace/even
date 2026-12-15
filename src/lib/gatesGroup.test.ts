import { describe, expect, it } from "vitest";
import { groupGates, type Gate } from "./gates";

const g = (gateId: string, runId: string, kind?: string, identity = "Rain"): Gate => ({ gateId, runId, identity, tool: "Bash", command: gateId, kind });
const ids = (x: Gate[][]) => x.map((l) => l.map((y) => y.gateId).join(","));

describe("groupGates", () => {
  it("puts one agent's plain requests on one card, in order", () => {
    expect(ids(groupGates([g("1", "a", "risky"), g("2", "b"), g("3", "a"), g("4", "a", "risky")]))).toEqual(["1,3,4", "2"]);
  });
  it("never groups a request that has its own choices", () => {
    const kinds = ["card", "card-desk", "vault", "scope", "secret", "ungranted", "crossing", "something-new"];
    const list = [g("0", "a"), ...kinds.map((k) => g(k, "a", k)), ...kinds.map((k) => g(`${k}2`, "a", k))];
    expect(groupGates(list).every((x) => x.length === 1)).toBe(true);
  });
});
