// Test stand-in for Even's side of a brokered call (connect_broker.rs and
// connect_call.rs): it holds the values and runs the runtime as the engine, one
// process per call. Even itself makes these calls in Rust.
import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const RUNTIME = join(dirname(fileURLToPath(import.meta.url)), "..", "runtime");
const data = (code) => `data:text/javascript;base64,${Buffer.from(code).toString("base64")}`;
const BOOT =
  "let b='';process.stdin.setEncoding('utf8').on('data',c=>b+=c);process.stdin.on('end',()=>{const m=JSON.parse(b);globalThis.__evenEngine=m.req;import(m.url)})";

export function runEngine(req, home) {
  const code = readFileSync(join(RUNTIME, "even-connect.mjs"), "utf8").replace(
    '"./signers.mjs"',
    JSON.stringify(data(readFileSync(join(RUNTIME, "signers.mjs"), "utf8"))),
  );
  return new Promise((resolve) => {
    const p = spawn(process.execPath, ["-e", BOOT], { env: { PATH: process.env.PATH, EVEN_CONNECT_HOME: home } });
    let out = "";
    p.stdout.setEncoding("utf8").on("data", (c) => (out += c));
    p.stderr.on("data", (c) => process.stderr.write(c));
    p.on("close", () => resolve(JSON.parse(out.trim().split("\n").pop())));
    p.stdin.end(JSON.stringify({ url: data(code), req }));
  });
}

// Answers the three brokered routes, or returns null for any other path.
// `vault(name, account)` gives a value; `refresh(service, account)` renews one.
export async function broker(path, f, { dir, home, vault, refresh }) {
  if (!["/connect/have", "/connect/call", "/connect/poll"].includes(path)) return null;
  const manifest = JSON.parse(readFileSync(join(dir, `${f.service}.json`), "utf8"));
  const a = manifest.auth;
  const names = [a.secret, `${a.secret}_USER`, manifest.base_url_secret, ...(a.credentials || []).map((c) => c.secret)];
  for (const c of manifest.connect_params || []) names.push(`${manifest.id}_${c.name}`.replace(/-/g, "_").toUpperCase());
  const values = () =>
    Object.fromEntries(names.filter(Boolean).map((n) => [n, vault(n, f.account)]).filter(([, v]) => v));
  if (path === "/connect/have") return { ok: true, have: Object.keys(values()) };
  const go = () =>
    runEngine(
      { op: path === "/connect/poll" ? "poll" : "call", manifest, tool: f.tool, trigger: f.trigger, args: f.args, account: f.account, values: values(), hosts: null },
      home,
    );
  const r = await go();
  if (r.status === 401 && a.kind === "oauth2" && refresh) {
    refresh(f.service, f.account);
    return go();
  }
  return r;
}
