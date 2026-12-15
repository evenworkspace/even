import { readFileSync } from "node:fs";
import { expect, it } from "vitest";

const read = (f: string) => readFileSync(`src/components/${f}`, "utf8");

// An agent driving Even's interface must not be able to answer for the user:
// not in the assistant's chat box, not on a button that says yes.
it("what speaks as the user is closed to agents", () => {
  const chat = read("AssistantView.tsx");
  expect(chat).toMatch(/data-even-ui="ea-composer"[\s\S]{0,140}data-even-private="as-user"/);
  expect(chat).toMatch(/aria-label="Send"\s+data-even-private="as-user"/);
  expect(read("AssistantStage.tsx")).toMatch(/function ConfirmView[\s\S]{0,300}data-even-private="as-user"/);
  expect(read("AssistantPanels.tsx")).toMatch(/data-even-private="as-user" onClick=\{\(\) => sendToEa\(`Approved/);
  expect(read("EvenAgentsGovernance.tsx")).toContain('data-even-private="org-approval"');
});
