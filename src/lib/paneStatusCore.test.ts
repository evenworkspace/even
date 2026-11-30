import { describe, it, expect } from "vitest";
import { classifyPaneState, lastActivityLine } from "./paneStatusCore";

describe("classifyPaneState", () => {
  it("busy when msSinceOutput < 3000", () => {
    expect(
      classifyPaneState({ bellUnanswered: false, msSinceOutput: 1000, tailLines: [] })
    ).toBe("busy");
  });

  it("busy overrides bell and tail even at 0ms", () => {
    expect(
      classifyPaneState({
        bellUnanswered: true,
        msSinceOutput: 0,
        tailLines: ["~/code/even ❯"],
      })
    ).toBe("busy");
  });

  it("waiting when bell unanswered with shell prompt tail", () => {
    expect(
      classifyPaneState({
        bellUnanswered: true,
        msSinceOutput: 5000,
        tailLines: ["~/code/even ❯"],
      })
    ).toBe("waiting");
  });

  it("waiting for Claude Code permission menu", () => {
    expect(
      classifyPaneState({
        bellUnanswered: false,
        msSinceOutput: 5000,
        tailLines: ["Do you want to proceed?", "❯ 1. Yes", "2. No"],
      })
    ).toBe("waiting");
  });

  it("waiting for plain y/n prompt", () => {
    expect(
      classifyPaneState({
        bellUnanswered: false,
        msSinceOutput: 5000,
        tailLines: ["Continue? [Y/n]"],
      })
    ).toBe("waiting");
  });

  it("waiting for yes/no prompt", () => {
    expect(
      classifyPaneState({
        bellUnanswered: false,
        msSinceOutput: 5000,
        tailLines: ["Overwrite file? (yes/no)"],
      })
    ).toBe("waiting");
  });

  it("waiting for 'Do you want' phrase", () => {
    expect(
      classifyPaneState({
        bellUnanswered: false,
        msSinceOutput: 5000,
        tailLines: ["Do you want to install the package?"],
      })
    ).toBe("waiting");
  });

  it("waiting for 'Press Enter' phrase", () => {
    expect(
      classifyPaneState({
        bellUnanswered: false,
        msSinceOutput: 5000,
        tailLines: ["Press Enter to continue..."],
      })
    ).toBe("waiting");
  });

  it("waiting for numbered menu marker", () => {
    expect(
      classifyPaneState({
        bellUnanswered: false,
        msSinceOutput: 5000,
        tailLines: ["Select an option:", "❯ 1. Run tests", "  2. Build", "  3. Deploy"],
      })
    ).toBe("waiting");
  });

  it("waiting when last line ends with question mark", () => {
    expect(
      classifyPaneState({
        bellUnanswered: false,
        msSinceOutput: 5000,
        tailLines: ["All tests passed.", "Would you like to continue?"],
      })
    ).toBe("waiting");
  });

  it("done for bare zsh prompt after job", () => {
    expect(
      classifyPaneState({
        bellUnanswered: false,
        msSinceOutput: 5000,
        tailLines: ["~/code/even ❯"],
      })
    ).toBe("done");
  });

  it("done for bare $ prompt", () => {
    expect(
      classifyPaneState({
        bellUnanswered: false,
        msSinceOutput: 5000,
        tailLines: ["$"],
      })
    ).toBe("done");
  });

  it("done for bare # prompt (root)", () => {
    expect(
      classifyPaneState({
        bellUnanswered: false,
        msSinceOutput: 5000,
        tailLines: ["/root #"],
      })
    ).toBe("done");
  });

  it("done for user@host % prompt", () => {
    expect(
      classifyPaneState({
        bellUnanswered: false,
        msSinceOutput: 5000,
        tailLines: ["user@host ~ %"],
      })
    ).toBe("done");
  });

  it("done for multiple output lines ending in shell prompt", () => {
    expect(
      classifyPaneState({
        bellUnanswered: false,
        msSinceOutput: 5000,
        tailLines: ["fetching data...", "Done!", "~/code ❯"],
      })
    ).toBe("done");
  });

  it("done for empty tailLines", () => {
    expect(
      classifyPaneState({ bellUnanswered: false, msSinceOutput: 5000, tailLines: [] })
    ).toBe("done");
  });

  it("done when tail is non-prompt text with no question patterns", () => {
    expect(
      classifyPaneState({
        bellUnanswered: false,
        msSinceOutput: 5000,
        tailLines: ["npm ERR! code E404", "npm ERR! 404 Not Found"],
      })
    ).toBe("done");
  });

  it("waiting for 'proceed' phrase", () => {
    expect(
      classifyPaneState({
        bellUnanswered: false,
        msSinceOutput: 5000,
        tailLines: ["Proceed with installation?"],
      })
    ).toBe("waiting");
  });

  it("done when tail has a prompt but no bell and stale output", () => {
    expect(
      classifyPaneState({
        bellUnanswered: false,
        msSinceOutput: 15000,
        tailLines: ["~/project ❯"],
      })
    ).toBe("done");
  });
});

describe("lastActivityLine", () => {
  it("returns the newest non-empty line", () => {
    expect(
      lastActivityLine(["old line", "middle line", "newest line"])
    ).toBe("newest line");
  });

  it("returns empty string for empty input", () => {
    expect(lastActivityLine([])).toBe("");
  });

  it("collapses whitespace", () => {
    expect(
      lastActivityLine(["hello    world   foo"])
    ).toBe("hello world foo");
  });

  it("truncates to 80 characters", () => {
    const long = "a".repeat(100);
    const result = lastActivityLine([long]);
    expect(result).toBe("a".repeat(80));
    expect(result.length).toBe(80);
  });

  it("does not truncate lines shorter than 80", () => {
    const short = "hello world";
    expect(lastActivityLine([short])).toBe(short);
  });

  it("single element returns that element", () => {
    expect(lastActivityLine(["only line"])).toBe("only line");
  });

  it("trims trailing whitespace", () => {
    expect(lastActivityLine(["  hello   "])).toBe("hello");
  });
});
