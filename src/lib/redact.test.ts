import { describe, expect, it } from "vitest";
import { redactMessages, redactSecrets, redactValue } from "@/lib/redact";

// These cases are deliberately the SAME ones the Rust redactor asserts in
// src-tauri/src/telegram.rs. Two implementations guard the same boundary, so
// they have to agree; if you change a rule, change it in both.

describe("redactSecrets", () => {
  it("masks the key shapes agents actually echo", () => {
    // The real leak: an agent ran `KEY=phx_... curl ...` and the whole command
    // was mirrored to a remote surface.
    const leaked =
      'KEY=phx_FAKEtestKEYnotREAL000000000000000000000000000000\ncurl -H "Authorization: Bearer $KEY"';
    const out = redactSecrets(leaked);
    expect(out).not.toContain("phx_FAKEtestKEYnotREAL000000000000000000000000000000");
    expect(out).toContain("KEY=[redacted]");
    expect(out).toContain("curl");
  });

  it("masks vendor-prefixed, structural and unbranded secrets", () => {
    const secrets = [
      "sk-ant-api03-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      "ghp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      "xoxb-1111111111-2222222222-aaaaaaaaaaaaaaaaaaaa",
      "AKIAIOSFODNN7EXAMPLE",
      "AIzaSyA-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      "1234567890:AAFakeTokenUsedOnlyInRedactionTests",
      "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.aaaaaaaaaaaaaaaaaaaa",
      // Unbranded: an AWS *secret* key has no prefix at all.
      "wJalrXUtnFEMIK7MDENGbPxRfiCYEXAMPLEKEY",
      "aB3dEf6GhJ9kLmN2pQrS5tUvW8xYz1AbCdEf",
    ];
    for (const s of secrets) {
      expect(redactSecrets(`value ${s} end`), s).not.toContain(s);
    }
  });

  it("masks credentials inside connection strings", () => {
    const out = redactSecrets("postgres://admin:s3cr3tp4ssw0rd@db.internal:5432/main");
    expect(out).not.toContain("s3cr3tp4ssw0rd");
    expect(out).toContain("postgres://admin:[redacted]@db.internal");
  });

  it("masks whole PEM blocks", () => {
    const out = redactSecrets(
      "before\n-----BEGIN RSA PRIVATE KEY-----\nMIIabc\n-----END RSA PRIVATE KEY-----\nafter"
    );
    expect(out).not.toContain("MIIabc");
    expect(out).toContain("before");
    expect(out).toContain("after");
  });

  it("leaves ordinary output alone", () => {
    // A redactor that mangles normal output is one people switch off.
    const fine = [
      "I'll check the Even to-do list for this folder.",
      "run npm run build && cargo test --lib",
      "see https://even.dev/pager for details",
      "src-tauri/src/telegram.rs:260",
      "the key insight is that it caches",
      "33eedefab1c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6", // git SHA: single-case hex
      "4f300280-a034-4476-8bd2-fd8dfcfea750", // uuid: no uppercase
      "WryWebViewUIDelegate", // identifier: no digits
      "ANTHROPIC_API_KEY_ENVIRONMENT_VARIABLE", // shouty snake: no lowercase
      "amos@example.com", // email, not a connection string
    ];
    for (const s of fine) expect(redactSecrets(s), s).toBe(s);
  });
});

describe("redactValue", () => {
  it("reaches strings nested anywhere in tool payloads", () => {
    const out = redactValue({
      cmd: "deploy",
      env: { API_KEY: "ghp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" },
      args: ["--token", "sk-ant-api03-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"],
      retries: 3,
    });
    const json = JSON.stringify(out);
    expect(json).not.toContain("ghp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    expect(json).not.toContain("sk-ant-api03-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    expect(json).toContain("deploy");
    expect(out).toMatchObject({ retries: 3 });
  });
});

describe("redactMessages", () => {
  const secret = "ghp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

  const sample = () => [
    {
      id: "m1",
      role: "assistant",
      reasoning: `I should use ${secret}`,
      parts: [
        { type: "text", text: `exporting ${secret} now` },
        {
          type: "tool",
          tool: {
            id: "t1",
            name: "Bash",
            input: { command: `curl -H "Auth: ${secret}"` },
            output: `responded with ${secret}`,
          },
        },
      ],
      errorText: `failed using ${secret}`,
    },
  ];

  it("scrubs text, reasoning, tool input/output and errors", () => {
    const json = JSON.stringify(redactMessages(sample() as never));
    expect(json).not.toContain(secret);
    // Everything else still readable.
    expect(json).toContain("curl");
    expect(json).toContain("Bash");
  });

  it("does not mutate the caller's messages", () => {
    // The desktop panel renders from this same array and must keep full
    // fidelity — redaction is for what leaves the machine.
    const msgs = sample();
    redactMessages(msgs as never);
    expect(JSON.stringify(msgs)).toContain(secret);
  });
});
