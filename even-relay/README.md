# Even Mission Control relay

Supervise and approve your Even agent fleet from Telegram. Outbound-only: the
relay runs on your machine, long-polls Telegram for button taps, and calls each
running Even window's localhost bridge. **No public endpoint, no tunnel, no
webhook.**

```
 agent hits a risky command
   -> Even gate pauses (PreToolUse hook, up to 30 min)
   -> relay sees it on /gate-list  -> Telegram card  [Approve] [Deny]
   -> you tap  -> allowlist check  -> POST /gate-decide  -> agent unblocks
   -> card edited to its final state (approved / denied / auto-denied)
```

## Setup (one time)

1. **Create a bot.** DM [@BotFather](https://t.me/BotFather) → `/newbot` → copy the token.
2. **First run** writes a config template and exits:
   ```sh
   node even-relay/relay.mjs
   ```
   It creates `~/.even/telegram.json` and prints a pair code.
3. **Add your token** to `~/.even/telegram.json` (`"botToken": "123456:ABC..."`).
4. **Run it again**, then DM your bot:
   ```
   /pair ABC123
   ```
   (the code printed on startup). That binds the bot to **your** chat — nobody else
   can drive it.

That's it. Leave the relay running (Even can launch it for you; or run it in a
terminal / `pm2` / a launch agent). Risky commands from any running Even window
now arrive as Telegram cards.

## Commands

- Tap **Approve / Deny** on a card to decide.
- `/status` — fleet snapshot (active agents per Even window).

## Security model

- **Bot token** lives in `~/.even/telegram.json` (0600), never logged. Rotate via
  @BotFather if leaked, then update the file.
- **Owner chat-id allowlist:** only the paired chat can approve/deny. Every other
  message and callback is ignored. No first-inbound auto-bind — pairing requires
  the code.
- **The localhost bridge token never leaves your machine** and is never the remote
  credential. The relay reads it locally to call `127.0.0.1`.
- **Command rendering is sanitized** (control chars, zero-width, and bidi-override
  characters are stripped/escaped) so a card can't be made to misrepresent a command.
- **Single-run lock** (`~/.even/relay.lock`): a second relay with the same token
  refuses to start, so `getUpdates` offsets never race.

## Best-effort, not guaranteed control

Telegram delivery can be delayed (mobile push, muted chats, outages). If you don't
decide within the gate window (default 30 min, `EVEN_GATE_TIMEOUT_MS`), the command
is **auto-denied** — the safe default — and the card is updated to say so.

## Files

- `~/.even/telegram.json` — bot token, owner chat-id, pair code
- `~/.even/bridges/<instanceId>.json` — each running Even window (written by the app)
- `~/.even/relay-state.json` — notified-gate dedup + callback map + update offset
- `~/.even/relay.lock` — single-run lock
