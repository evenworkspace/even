import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { stepText } from "@/lib/toolStep";

const say = (name: string, input: unknown = {}) => stepText({ id: "x", name, input });
const even = (name: string, input: unknown = {}) => say(`mcp__even__${name}`, input);

describe("every step says what it worked on", () => {
  it("in the browser and in Even", () => {
    expect(even("browser_open_tab", { url: "https://www.github.com/pulls?token=abc#x" })).toBe("Opened github.com/pulls");
    expect(even("browser_eval", { js: "// title\ndocument.title" })).toBe("Ran a script in the page: document.title");
    expect(even("browser_click", { x: 10, y: 20 })).toBe("Clicked the spot 10, 20");
    expect(even("browser_click", { selector: 'div[data-testid="tweetTextarea_0"]' })).toBe("Clicked “tweet Textarea 0”");
    expect(even("browser_click", { selector: "form > #save-button" })).toBe("Clicked “save button”");
    expect(even("browser_eval", { js: "(function(){ return document.title })()" })).toBe("Ran a script in the page: document.title })()");
    expect(even("app_click")).toBe("Clicked on the app");
    expect(even("browser_press_key", { key: "k", modifiers: ["meta"] })).toBe("Pressed meta + k");
    expect(even("even_terminal_read", { paneId: "p3" })).toBe("Read what is in terminal p3");
    expect(even("even_run_in_pane", { paneId: "p3", text: "npm test\n" })).toBe("Typed in terminal p3: npm test");
    expect(even("even_workspace", { sections: ["panes", "todo"] })).toBe("Looked at your workspace: panes, todo");
    expect(even("even_todo_add", { title: "Ship it" })).toBe("Added the to-do “Ship it”");
    expect(even("even_todo_update", { title: "Ship it", status: "done" })).toBe("Marked the to-do “Ship it” as done");
    expect(even("even_todo_update", { id: "1", status: "in_progress" })).toBe("Marked the to-do as in progress");
    expect(even("even_command", { id: "show-themes" })).toBe("Ran Even's command show themes");
    expect(even("even_launch_agent", { agentId: "codex", task: "Fix it" })).toBe("Started codex: “Fix it”");
  });

  it("reads a tool it does not know from its name", () => {
    expect(even("even_docker_list")).toBe("Listed containers");
    expect(even("even_docker_logs", { id: "postgres" })).toBe("Read the log of a container: postgres");
    expect(even("even_docker_stop", { id: "9f8e7d6c5b4a39281706" })).toBe("Stopped a container");
    expect(even("even_mcp_list")).toBe("Listed MCP servers");
    expect(say("mcp__acme__list_invoices")).toBe("Listed invoices (acme)");
    expect(say("mcp__evenpkg_412c09b329dc_bb636bb905_flutterflow_mcp__validate", { file: "/a/app.yaml" })).toBe("Checked app.yaml (flutterflow mcp)");
    expect(say("mcp__acme__validate")).toBe("Used validate (acme)");
    expect(even("even_agent_package", '{"manifestJson": "{broken')).toBe("Packaged an agent");
    expect(say("mcp__termem__search", { query: "login" })).toBe("Searched earlier work for “login”");
    expect(say("mcp__termem__search")).toBe("Searched earlier work");
  });

  it("leaves out what was typed into a page", () => {
    for (const t of ["browser_type", "app_type", "even_ui_type"]) expect(even(t, { selector: "#pw", text: "hunter2" })).not.toContain("hunter2");
  });

  it("does not break on odd input", () => {
    for (const i of [undefined, null, 3, "", "[]", "{", [null], { selector: 4, files: "x", modifiers: null }]) {
      for (const t of ["browser_click", "ea_attach", "even_run_in_pane", "x"]) expect(even(t, i).length).toBeGreaterThan(3);
    }
  });

  it("has a line of its own for every tool Even gives an agent", () => {
    const src = readFileSync(fileURLToPath(new URL("../../even-browser/even-browser.mjs", import.meta.url)), "utf8");
    const names = [...src.matchAll(/\n {4}name: "(\w+)",/g)].map((m) => m[1]);
    expect(names.length).toBeGreaterThan(100);
    const vague = names.filter((n) => /^Used (even|ea|a tool)\b/i.test(even(n)) || !/^[A-Z]/.test(even(n)));
    expect(vague).toEqual([]);
    if (process.env.SHOW) console.log(names.map((n) => `${n}: ${even(n)}`).join("\n"));
  });
});
