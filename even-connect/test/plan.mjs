// The requests the runtime would send, for the Rust test that compares them with
// Even's own (connect_call.rs, the_requests_are_the_runtimes). Reads the jobs
// on stdin, sends nothing.
import { tmpdir } from "node:os";
import { runEngine } from "./engine.mjs";

let input = "";
for await (const c of process.stdin.setEncoding("utf8")) input += c;
process.stdout.write(JSON.stringify(await runEngine({ op: "plan", ...JSON.parse(input) }, tmpdir())));
