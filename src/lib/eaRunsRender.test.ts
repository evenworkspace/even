import { describe, expect, it, vi } from "vitest";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(() => Promise.resolve([])) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(() => Promise.resolve(() => {})) }));

import { RunRow } from "@/components/RunHistory";
import { MissionTargets } from "@/components/MissionTargets";
import type { Mission, Run } from "@/lib/ea";

// Smoke renders (node, no DOM): the new drawer pieces render their data.
describe("run history and mission targets render", () => {
  it("a run row shows its name, kind and summary", () => {
    const r: Run = {
      id: "run_1",
      kind: "mission",
      name: "Mission: Grow the list",
      refId: "r_1",
      mission: "m_1",
      trigger: "schedule",
      startedMs: 1_000,
      endedMs: 61_000,
      status: "failed",
      engine: "claude",
      model: "",
      summary: "",
      error: "The turn timed out.",
      thread: "ea",
      messageIds: ["msg1"],
      checklist: [],
      detail: "",
    };
    const html = renderToStaticMarkup(createElement(RunRow, { r }));
    expect(html).toContain("Mission: Grow the list");
    expect(html).toContain("The turn timed out.");
    expect(html).toContain('data-run-id="run_1"');
  });

  it("targets show progress and values; nothing renders for a mission without targets", () => {
    const m: Mission = {
      id: "m_1",
      title: "Grow the list",
      goal: "More readers",
      company: "",
      status: "active",
      plan: [],
      team: [],
      log: [],
      cadenceMinutes: 120,
      routineId: "r_1",
      createdMs: 0,
      updatedMs: 0,
      targets: [
        {
          id: "t1",
          metric: "Signups",
          target: 500,
          unit: "users",
          deadline: "",
          start: null,
          current: 125,
          updatedMs: 1,
          history: [
            { ts: 0, value: 50, note: "" },
            { ts: 1, value: 125, note: "" },
          ],
        },
      ],
    };
    const html = renderToStaticMarkup(createElement(MissionTargets, { m, editable: true, refresh: () => {} }));
    expect(html).toContain("Signups");
    expect(html).toContain("125 of 500 users");
    expect(html).toContain("25%");
    expect(html).toContain("width:25%");
    expect(html).toContain("<svg");
    expect(html).toContain("Add a target");
    const bare = renderToStaticMarkup(createElement(MissionTargets, { m: { ...m, targets: [] }, editable: false, refresh: () => {} }));
    expect(bare).toBe("");
  });
});
