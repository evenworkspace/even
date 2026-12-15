import { describe, expect, it } from "vitest";
import type { ChatMessage, RoutineRunRef } from "@/lib/agentChat";
import {
  ROUTINE_MAX_CONCURRENT,
  fallbackThreadId,
  isRoutineThread,
  queuedLabels,
  recordIds,
  routineThreadKey,
  runOutcome,
  startable,
  threadIdle,
  type Marker,
} from "@/lib/eaRoutineRuns";

const marker = (id: string, state: RoutineRunRef["state"], name = id): Marker => ({
  id,
  role: "user",
  parts: [{ type: "text", text: `[Routine: ${name}] go` }],
  routineRun: { runId: `run_${id}`, routineId: `r_${id}`, name, thread: `ea--rt_${id}`, state, prompt: "go" },
});
const a = (id: string, text: string, extra: Partial<ChatMessage> = {}): ChatMessage => ({
  id,
  role: "assistant",
  parts: text ? [{ type: "text", text }] : [],
  ...extra,
});
const prompt: ChatMessage = { id: "p", role: "user", parts: [{ type: "text", text: "[Routine: X] go" }] };

describe("routine runs in the background", () => {
  it("run in their own thread of the assistant, never the main one", () => {
    expect(routineThreadKey("rt_ab12")).toBe("ea--rt_ab12");
    expect(isRoutineThread("ea--rt_ab12")).toBe(true);
    expect(isRoutineThread("ea")).toBe(false);
    expect(isRoutineThread("ea--t1")).toBe(false);
    expect(isRoutineThread("other--rt_x")).toBe(false);
    // Without a backend-minted id, one is made from the run id, filename-safe.
    expect(fallbackThreadId("run_1f/../x")).toBe("rt_run_1fx");
    expect(isRoutineThread(routineThreadKey(fallbackThreadId("")))).toBe(true);
  });

  it("a small cap: the rest wait their turn, oldest first", () => {
    expect(ROUTINE_MAX_CONCURRENT).toBe(2);
    const all = [marker("a", "running"), marker("b", "queued"), marker("c", "queued"), marker("d", "done")];
    expect(startable(all).map((m) => m.id)).toEqual(["b"]);
    expect(startable([marker("b", "queued"), marker("c", "queued"), marker("e", "queued")]).map((m) => m.id)).toEqual(["b", "c"]);
    expect(startable([marker("a", "running"), marker("b", "running"), marker("c", "queued")])).toEqual([]);
    // "Waiting: X" is only for runs genuinely queued behind other routine runs.
    expect(queuedLabels([marker("a", "running", "Night analytics"), marker("b", "queued", "Inbox sweep")])).toEqual(["Inbox sweep"]);
  });

  it("a run is over once its thread is loaded, quiet, with nothing waiting or running in the background", () => {
    const idle = { ready: true, streaming: false, queue: 0, bgTasks: 0 };
    expect(threadIdle(idle)).toBe(true);
    expect(threadIdle({ ...idle, ready: false })).toBe(false);
    expect(threadIdle({ ...idle, streaming: true })).toBe(false);
    expect(threadIdle({ ...idle, queue: 1 })).toBe(false);
    expect(threadIdle({ ...idle, bgTasks: 1 })).toBe(false);
  });

  it("reads how a run ended: done with its summary, failed, stopped, skipped, or lost to a quit", () => {
    const ok = runOutcome([prompt, a("1", "## Numbers\n**Signups up 4%**")]);
    expect(ok).toMatchObject({ state: "done", status: "ok", summary: "Numbers", needsYou: false });
    expect(ok.replies.map((m) => m.id)).toEqual(["1"]);

    const asks = runOutcome([prompt, a("1", "Two invoices are due. Pay them now?")]);
    expect(asks.needsYou).toBe(true);

    const failed = runOutcome([prompt, a("1", "", { error: true, errorText: "Couldn't reach the agent: timeout" })]);
    expect(failed).toMatchObject({ state: "failed", status: "failed", error: "Couldn't reach the agent: timeout" });

    const stopped = runOutcome([prompt, a("1", "", { error: true, errorText: "killed" })], { stopped: true });
    expect(stopped).toMatchObject({ state: "cancelled", status: "cancelled", summary: "Stopped." });

    const skip = a("s", "Skipped, the same run was already going.", {
      notice: { kind: "skip", status: "skipped", description: "", summary: "" },
    });
    expect(runOutcome([prompt, skip])).toMatchObject({ state: "cancelled", summary: "Skipped, the same run was already going." });

    expect(runOutcome([], { inherited: true })).toMatchObject({ state: "cancelled", summary: "Even closed before this run finished." });
  });

  it("files the marker and its replies with the run record", () => {
    expect(recordIds(marker("m", "done"), [a("1", "x"), a("2", "y")])).toEqual(["m", "1", "2"]);
  });
});
