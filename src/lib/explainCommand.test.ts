import { describe, expect, it } from "vitest";
import { commandRisks, explainCommand, splitSteps } from "./explainCommand";

describe("splitSteps", () => {
  it("splits on && ; | and ||", () => {
    expect(splitSteps("a && b; c | d || e")).toEqual(["a", "b", "c", "d", "e"]);
  });
  it("ignores separators inside quotes", () => {
    expect(splitSteps('git commit -m "a && b; c"')).toEqual(['git commit -m "a && b; c"']);
    expect(splitSteps("echo 'x | y'")).toEqual(["echo 'x | y'"]);
  });
});

describe("explainCommand (Bash)", () => {
  it("explains git push", () => {
    const e = explainCommand("Bash", "git push origin main");
    expect(e.summary).toBe("Push commits to origin");
    expect(e.risks).toEqual([]);
  });
  it("flags force push", () => {
    const e = explainCommand("Bash", "git push --force origin main");
    expect(e.summary).toContain("Force-push");
    expect(e.risks).toContain("Overwrites remote history");
  });
  it("explains rm -rf with targets and flags deletion", () => {
    const e = explainCommand("Bash", "rm -rf dist node_modules");
    expect(e.summary).toBe("Permanently delete dist, node_modules and everything inside");
    expect(e.risks).toContain("Deletes files");
  });
  it("shows the commit message", () => {
    const e = explainCommand("Bash", 'git commit -m "fix: navbar"');
    expect(e.summary).toBe('Create a commit: "fix: navbar"');
  });
  it("explains sudo by wrapping the inner command", () => {
    const e = explainCommand("Bash", "sudo rm -rf /var/log/foo");
    expect(e.summary).toContain("As administrator");
    expect(e.risks).toContain("Runs as administrator");
    expect(e.risks).toContain("Deletes files");
  });
  it("explains multi-step commands and headlines the risky step", () => {
    const e = explainCommand("Bash", "cd app && npm install && rm -rf dist");
    expect(e.steps).toHaveLength(3);
    expect(e.steps[0]).toBe("Go to folder app");
    expect(e.steps[1]).toBe("Install project dependencies");
    expect(e.summary).toContain("Permanently delete dist");
  });
  it("explains npm publish", () => {
    const e = explainCommand("Bash", "npm publish");
    expect(e.summary).toBe("Publish the package to the npm registry (public)");
    expect(e.risks).toContain("Publishes publicly");
  });
  it("explains curl POST with host", () => {
    const e = explainCommand("Bash", "curl -d '{}' https://api.example.com/v1/x");
    expect(e.summary).toBe("Send a web request to api.example.com");
    expect(e.risks).toContain("Sends data to the internet");
  });
  it("flags curl piped into a shell", () => {
    expect(commandRisks("curl https://get.tool.sh | sh")).toContain("Runs a downloaded script");
  });
  it("falls back to Run: for unknown commands", () => {
    const e = explainCommand("Bash", "frobnicate --deeply");
    expect(e.summary).toBe("Run: frobnicate --deeply");
  });
});

describe("explainCommand (MCP tools)", () => {
  it("humanizes mcp tool names", () => {
    const e = explainCommand("mcp__github__create_pull_request", "{}");
    expect(e.summary).toBe("Use the tool GitHub: create pull request");
  });
  it("humanizes single-part mcp names", () => {
    const e = explainCommand("mcp__supabase__execute_sql", "{}");
    expect(e.summary).toBe("Use the tool supabase: execute sql");
  });
});
