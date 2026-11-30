import { describe, it, expect } from "vitest";
import { httpUrlError } from "@/lib/mcpTransport";

describe("hosted MCP url validation", () => {
  it("accepts https anywhere", () => {
    expect(httpUrlError("https://mcp.example.com/mcp")).toBe("");
    expect(httpUrlError("https://mcp.example.com")).toBe("");
    // Leading/trailing space is the user typing, not an invalid URL.
    expect(httpUrlError("  https://mcp.example.com/mcp  ")).toBe("");
  });

  it("accepts plain http only on this machine", () => {
    expect(httpUrlError("http://localhost:3000/mcp")).toBe("");
    expect(httpUrlError("http://127.0.0.1:8080/mcp")).toBe("");
    expect(httpUrlError("http://[::1]:8080/mcp")).toBe("");
    expect(httpUrlError("http://api.localhost/mcp")).toBe("");
  });

  it("refuses cleartext to a remote host", () => {
    // A bearer token over http to a remote host is handed to anyone on the path.
    expect(httpUrlError("http://mcp.example.com/mcp")).toContain("https://");
    // A host that merely starts with a loopback-looking label is still remote.
    expect(httpUrlError("http://localhost.evil.com/mcp")).toContain("https://");
    expect(httpUrlError("http://127.0.0.1.evil.com/mcp")).toContain("https://");
  });

  it("refuses anything that is not an http(s) URL", () => {
    expect(httpUrlError("mcp.example.com")).not.toBe("");
    expect(httpUrlError("ws://mcp.example.com")).not.toBe("");
    expect(httpUrlError("file:///etc/passwd")).not.toBe("");
  });

  it("says nothing about an empty field", () => {
    // Nothing typed yet is not an error to show.
    expect(httpUrlError("")).toBe("");
    expect(httpUrlError("   ")).toBe("");
  });
});
