import { describe, expect, it, vi } from "vitest";

const invokeMock = vi.hoisted(() => vi.fn((..._args: unknown[]) => Promise.resolve([] as unknown)));
vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(() => Promise.resolve(() => {})) }));

import {
  addDismissed,
  jobRunKey,
  jobsAsBgTasks,
  showJobOnStage,
  visibleJobs,
  type EaJob,
} from "@/lib/eaJobs";

const NOW = Date.now();

function job(p: Partial<EaJob> & { id: string }): EaJob {
  return {
    title: p.id,
    kind: "builder",
    agent: "claude",
    branch: `even/${p.id}`,
    worktree: `/w/${p.id}`,
    startedMs: NOW - 12 * 60_000,
    status: "running",
    endedMs: 0,
    hasReport: false,
    hasLog: true,
    ...p,
  };
}

describe("job helpers", () => {
  it("running first (oldest first), then ended not dismissed (newest first)", () => {
    const jobs = [
      job({ id: "new", startedMs: NOW - 1_000 }),
      job({ id: "done1", status: "done", endedMs: NOW - 50_000 }),
      job({ id: "old", startedMs: NOW - 99_000 }),
      job({ id: "done2", status: "done", endedMs: NOW - 10_000 }),
      job({ id: "gone", status: "died" }),
    ];
    const gone = jobRunKey(jobs[4]);
    expect(visibleJobs(jobs, [gone]).map((j) => j.id)).toEqual(["old", "new", "done2", "done1"]);
  });

  it("a dismissal is for one run: a rerun of the same id shows again", () => {
    const first = job({ id: "vault", status: "done", startedMs: 1 });
    const rerun = job({ id: "vault", status: "done", startedMs: 2 });
    const d = addDismissed([], jobRunKey(first));
    expect(visibleJobs([rerun], d)).toHaveLength(1);
    expect(visibleJobs([first], d)).toHaveLength(0);
  });

  it("dismissals are capped and not duplicated", () => {
    let d: string[] = [];
    for (let i = 0; i < 150; i++) d = addDismissed(d, `j${i}@1`);
    d = addDismissed(d, "j149@1");
    expect(d).toHaveLength(100);
    expect(d[d.length - 1]).toBe("j149@1");
  });

  it("only running jobs go to the phone, by name and branch", () => {
    const t = jobsAsBgTasks([job({ id: "vault", title: "Assistant Vault" }), job({ id: "x", status: "done" })]);
    expect(t).toEqual([{ id: "job:vault", kind: "job", description: "Assistant Vault · even/vault", started_ms: NOW - 12 * 60_000 }]);
  });
});

describe("a job's report and log open on the stage", () => {
  it("reads the report through ea_job_read and hands the stage a doc item", async () => {
    invokeMock.mockResolvedValueOnce({ text: "# Vault\n\nAll green.", truncated: false });
    const shown: unknown[] = [];
    await showJobOnStage({ id: "vault", title: "Assistant Vault" }, "report", (item) => shown.push(item));
    expect(invokeMock).toHaveBeenLastCalledWith("ea_job_read", { id: "vault", what: "report" });
    expect(shown).toEqual([
      { id: "job-report:vault", kind: "doc", title: "Assistant Vault report", doc: { markdown: "# Vault\n\nAll green." } },
    ]);
  });

  it("a read that fails rejects, so the indicator can show why", async () => {
    invokeMock.mockRejectedValueOnce("the report is not there yet");
    const show = vi.fn();
    await expect(showJobOnStage({ id: "vault", title: "V" }, "report", show)).rejects.toBe("the report is not there yet");
    expect(show).not.toHaveBeenCalled();
  });
});
