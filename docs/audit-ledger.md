# The Even audit ledger

Even keeps a local, append-only, hash-chained audit ledger of every security-relevant
action the app takes on your behalf. It is the system of record behind the "Audit"
section in the left sidebar, and the artifact an enterprise can export and verify
independently of Even.

## What is recorded

One JSON line per event, through a single hash-chain append path
(`src-tauri/src/even_agents/audit.rs`):

| Action | When | Subject recorded |
| --- | --- | --- |
| `secret:set` / `secret:delete` | A key is saved to or removed from the OS keychain via the broker | The secret ref (e.g. `even-secret://local-keychain/stripe`) |
| `secret:get` | The broker resolves or releases a secret to a consumer (MCP/tool child) | Secret ref + consumer + purpose |
| `package:install` / `package:uninstall` / `package:supersede` | An Even Agent package is installed, removed, or replaced | Package id, version, content digest, install id |
| `agent:launch` / `agent:resume` / `agent:run_end` | A workspace agent starts, resumes, or ends | Agent id, folder, run id, end status |
| `policy:deny` (and other policy decisions) | The policy engine allows, denies, or escalates something (install gate, secret access, org policy, connect flows) | What was requested, which policy area, the reason code |
| `mcp:launch` | A broker-launched MCP server starts | Server id + command digest |
| `ledger:checkpoint` | Even signs the current chain head with the device key | Head hash + entry count + signature |

Never recorded: secret values, tokens, env values, command lines, request/response
bodies, chat or file contents. Entries carry references and ids only, so the ledger
itself is safe to export and ship to a SIEM.

## Where it lives

```
~/.even/agent-packages/audit/
  ledger.jsonl        the chain itself, one entry per line
  head.json           authoritative head (seq + head hash), updated atomically
  checkpoints/        signed head checkpoints (survive ledger truncation)
  corrupt-tail.log    bytes recovered from a crash-truncated final line
  siem.json           optional SIEM forwarding config (syslog UDP or HTTPS NDJSON)
```

Appends are durable (fsync before success), serialized across processes with an
advisory file lock, and crash-safe (a partial final line is preserved and repaired,
never silently overwritten).

## How the hash chain works

Each entry contains `prev_hash` (the previous entry's hash) and `entry_hash`:

```
entry_hash = "sha256:" + SHA256("even-ledger-entry-v1\0" || JCS(entry without entry_hash))
```

`JCS` is RFC 8785 canonical JSON (sorted keys, compact). The first entry chains to
`SHA256("even-ledger-genesis-v1\0")`. Because every hash covers the previous hash,
editing or deleting ANY entry breaks every link after it.

A hash chain alone cannot detect deleting the tail, so Even additionally signs
checkpoints (count + head hash) with an ed25519 device key held in the OS keychain
and stores them as sidecar files. A shortened ledger then contradicts the newest
signed checkpoint and is reported as a suspected rollback.

## Reading it

- UI: the "Audit" sidebar section shows the newest entries and re-verifies the
  whole chain on every refresh. Green "Chain verified" means every hash and link
  checked out just now; red "Chain broken" means the file was altered.
- Frontend/Tauri: `even_agent_audit_tail`, `even_agent_audit_verify`,
  `even_agent_audit_export`, `even_agent_audit_checkpoint`.
- Bridge (agents/curl): `POST /audit/log` with the standard `X-Even-Token`, body
  `{"limit": 100}` (cap 500). Returns `{ chainValid, count, entries: [{ts, action,
  subject, outcome, hash, prev_hash}] }`, newest first, with the chain re-verified
  server-side per call.

## Verifying independently

No Even code required, just `jq` and `shasum` (the entries are ASCII strings and
integers, for which `jq -cjS` matches RFC 8785 canonical form):

```bash
L=~/.even/agent-packages/audit/ledger.jsonl
prev="sha256:$(printf 'even-ledger-genesis-v1\0' | shasum -a 256 | cut -d' ' -f1)"
ok=1
while IFS= read -r line; do
  [ "$(jq -r .prev_hash <<<"$line")" = "$prev" ] || { echo "LINK BROKEN at seq $(jq -r .seq <<<"$line")"; ok=0; break; }
  calc="sha256:$({ printf 'even-ledger-entry-v1\0'; jq -cjS 'del(.entry_hash)' <<<"$line"; } | shasum -a 256 | cut -d' ' -f1)"
  [ "$calc" = "$(jq -r .entry_hash <<<"$line")" ] || { echo "HASH MISMATCH at seq $(jq -r .seq <<<"$line")"; ok=0; break; }
  prev=$(jq -r .entry_hash <<<"$line")
done < "$L"
[ $ok = 1 ] && echo "chain OK ($(wc -l < "$L" | tr -d ' ') entries)"
```

`even_agent_audit_export` produces a self-contained bundle (manifest + verify
report + all entries + signed checkpoints) for handing to an auditor.

## The guarantee

Editing or deleting any entry breaks the chain and the badge turns red. Concretely:
change one character anywhere in `ledger.jsonl` and the next verification (UI badge,
bridge route, or the shell loop above) pinpoints the first broken sequence number.
Deleting entries from the end is caught by the signed checkpoint sidecars, which an
attacker cannot re-sign without the device key in the OS keychain.
