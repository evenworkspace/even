# Assistant Vault

Payment cards, one-time-code (TOTP) seeds and saved personal details that the
assistant and other agents can ask Even to **fill in**. They get names and last
four digits, not the values. The site that is filled gets the values, and an
agent with a shell is limited only by what the OS key store enforces (see "What
is NOT protected"). It extends Even's
existing secret broker (`secret_guard.rs`): saved logins stay in
`browser_import::passwords`, API keys stay in the Connect vault, and the Vault
screen shows all of them in one place.

Code: `src-tauri/src/vault/` (mod.rs, model.rs, policy.rs, store.rs, platform.rs,
grants.rs, run_sites.rs, approvers.rs, scripted.rs, totp.rs, fill.rs, engine_macos.rs,
engine_windows.rs, engine_linux.rs, guided.rs, qr.rs, vault_world.js),
`src-tauri/src/own_ui.rs`, `src-tauri/src/ui_control.rs`, `src-tauri/src/sites.rs`, `src-tauri/vault.m`,
`src/components/VaultDialog.tsx`, `src/components/GuidedFillBar.tsx`.

## Storage

- One AES-256-GCM file, `~/.even/vault/vault.enc` (0600, directory 0700),
  AAD `even-assistant-vault-v1`. Its 32-byte key is a keychain item under
  service `io.tryeven.app.vault`, account `vault-key`.
- Dev builds use `io.tryeven.app.vault.dev` and `vault-dev.enc`, so Even Dev
  never reads or overwrites the real vault.
- Test switches (`EVEN_VAULT_*`, `EVEN_MEMORY_NO_KEYCHAIN`) work in debug builds
  only and are read in one place, `dev_switch.rs`. A release build ignores them.
- Rollback: every save has a number. The newest number is also kept in the OS
  store (account `vault-revision`), encrypted with the vault key. A vault file
  with a lower number, or whose stored number is gone or forged, is an older
  copy. Even opens it, but each card is refused for agents until the user saves
  its limits again, trusted phones are forgotten, and API keys without a strict
  host list ask per host again. Passphrase mode and the Windows DPAPI file have
  no protected place for the number, so there an older copy is not noticed.
- Removing an item rewrites the vault without it. Older backups of the file
  still open with the same key. Even has no vault export.
- No plaintext index. A file that does not decrypt is an error, never an empty
  vault, and a missing key over an existing file is never replaced.
- Secret fields (`Card.number/cvc/name/billing`, `TotpItem.secret`) are
  zeroized on drop. Agents, the audit ledger and the UI list only ever get the
  explicit view types (`CardView`, `TotpView`, `IdentityView`).

## Platforms

`platform.rs` puts the key store (`VaultStore`) and the user check
(`VaultUnlock`) behind traits, one implementation per OS chosen with
`cfg(target_os)`. The vault file and everything above it are the same on
every OS.

| | Key store | Unlock | Fill into pages |
| --- | --- | --- | --- |
| macOS | Keychain (`keyring` apple-native) | Touch ID, else the Mac password (`passkeys.m`) | Yes (`engine_macos.rs`, `vault.m`) |
| Windows | Credential Manager (`keyring` windows-native); if that write fails, the key sealed with DPAPI for the current user in `vault.key.dpapi` | Windows Hello (`UserConsentVerifier`, parented to Even's window); without Hello, the Windows sign-in prompt (CredUI) checked with `LogonUserW`; only the account Even runs as counts | Yes (`engine_windows.rs`, WebView2) |
| Linux | Secret Service (GNOME Keyring, KWallet) over D-Bus; with none answering, an Even passphrase: argon2id (m=64 MiB, t=3, p=1) wraps the key in `vault.key.wrapped` (0600) | polkit `io.tryeven.app.vault-unlock` (`auth_self`, shipped in the deb/rpm) via `pkcheck`; without polkit, the Even passphrase | Yes (`engine_linux.rs`, WebKitGTK 2.40 or newer) |

- The unlock protects the Vault screen: showing and changing items. It does not
  stop agents asking to use items. It lasts two minutes and ends at once when
  the Vault screen closes.
- A refused store is an error on every OS, never "no key yet". On Linux, when a
  vault exists and the keyring does not answer, Even says so instead of offering
  a new passphrase, which would lock the user out of the old vault.
- `pkcheck` and `pkaction` are run from `/usr/bin`, not found through PATH.
- Passphrase mode never writes the key or a value in plain text. The key is
  only in memory after the passphrase is typed; Lock now drops it and the
  decrypted vault, so agents cannot use cards until the next unlock.
- Secret Service without polkit (AppImage, minimal desktops): the key stays in
  the keyring and the Vault screen asks for an Even passphrase, checked against
  an argon2id-wrapped value stored inside the encrypted vault.
- The UI names the method from the backend (`unlockMethod`, `unlockLabel`):
  "Touch ID", "Windows Hello", "your system password", "your Even passphrase".
- `EVEN_VAULT_FORCE_PASSPHRASE=1` (debug builds) runs passphrase mode on any OS
  for testing; `EVEN_VAULT_TEST_APPROVE=1` (debug builds) skips the OS prompt.

## How Even reaches into pages

One script, `vault_world.js`, finds and fills fields on every OS. It runs in a
script world of Even's own, next to the page's scripts but out of their reach:
the page cannot see its variables, call it or change its built-ins. `fill.rs`
holds the shared part, and one engine per OS puts the script in each frame and
calls it. Cards, codes, saved passwords, details and the two-step QR picture all
use it.

| | macOS | Windows | Linux |
| --- | --- | --- | --- |
| Own script world | WebKit content world | `Page.createIsolatedWorld`, through the DevTools protocol WebView2 offers inside the app | WebKitGTK script world |
| Frames from other sites | Called directly | Each is a DevTools session (`Target.setAutoAttach`, flat), repeated for frames inside them | The frame's script asks Even for work through a message handler that exists only in Even's world |
| Who says which site a frame is | WebKit | The browser (`Page.getFrameTree`), and the script must agree. For `about:` and `srcdoc` frames, the script alone | The script alone (`self.origin` in Even's world) |
| How values travel | Call arguments | Call arguments | Call arguments for the page, message reply for frames in it |
| QR pictures | The system's reader | `rqrr` (Rust) | `rqrr` (Rust) |

- **Linux is weaker in one way.** WebKitGTK does not tell Even which frame a
  message came from, so the site name is the one Even's isolated script reads.
  A page cannot change that, but a break-in of the web process could, where
  macOS and Windows would still have the browser's own answer.
- **Windows:** no remote debugging port is opened, and the `Runtime` and
  `Debugger` domains are never switched on, which a page could notice.
- **Old Linux systems:** the functions that came with WebKitGTK 2.40 are looked
  up when Even runs. Without them Even starts as usual, fills nothing, and says
  that the system's WebKitGTK is too old.
- **A document is named, not just a frame.** Each job carries the id and origin
  of the document it was planned for. A frame that moved on in the meantime
  answers "moved" and gets nothing.
- Nothing uses `window.postMessage` or anything else the page can see.
- **Windows, pop-ups:** WebView2 does not say whether a window a tab opened is
  still there, so Even assumes it is. After an agent ran a script in a tab that
  opened one, fills on that site may stay refused longer than on macOS or Linux.

## Grants

An approval of a card payment becomes a grant (`grants.rs`) bound to one agent,
one card, one site (host), one currency and a per-use cap (the approved
amount), with a use count and an expiry:

- **Approve and fill**: one use, consumed at once.
- **Allow 15 min** (desktop card and paired phone; Telegram stays once/deny):
  up to 3 fills, each for an amount the agent gives up to the approved one, for
  15 minutes.

The card's limits (sites, per use, monthly, one-time) are still checked on
every use, before the grant. A use that needs no question, through "Allow 15 min"
or the card's own settings, asks again when an agent has run a script on that
site, or on the provider's site the card goes to, since the last yes. Codes and
passwords do the same. Grants are in memory only (a restart ends them),
are revoked when the card is edited, removed or its limits change, show under
Activity with a Revoke button (no unlock needed to take power away), and
every `grant`, `grant-use`, `revoke` and `expire` is in the ledger.

## API keys: placeholders and allowed hosts

Agents never receive an API key. `even_secret_request` takes a request with
`{{secret:NAME}}` placeholders; Even fills the values in, sends it with
redirects off, and scrubs the values from the response.

Connect calls (`even-connect`) with a stored key are made by Even as well, in
Rust (`integrations/connect_call.rs`). No other program is given the key: Node.js
is not needed for the call, and a program that puts itself first on the PATH as
`node` gets nothing. The runtime still makes the call itself when the key is in
the agent's own environment, where that agent can read it anyway. A test compares
the two for every tool of every built-in connector. A key never follows a
redirect to another host, and a redirect from https to http is refused.

Each key has an allowed-hosts list (`SecretHosts {hosts, strict}`) stored
inside the encrypted vault, edited in the Keys tab (unlock needed):

- A listed host (exact, or `*.example.com` for subdomains) goes through.
- An unlisted host asks the user; "always" adds it to the list.
- A strict key refuses unlisted hosts without asking.
- The earlier plain `~/.even/secret-hosts.json` is moved inside the vault once
  and deleted, so an agent with a shell can no longer widen a key's reach by
  editing a file. A locked vault means "ask", never "allowed".

## Locked tabs after a fill

Every fill (card, code, password, details) locks the tab before any value is
sent to the page, until its top page is a new document. A site that never
changes page stays locked until the tab is reloaded.

A browser can rebuild a page it left, with what was typed in it, when someone goes
Back or Forward. Chrome and WebView2 do this with card fields. Two layers stop it:

- Before filling, Even turns off autocomplete on each field and on its form, which
  is what browsers go by, and keeps it off if the page changes it back. The page
  then comes back empty. (A page's own code that looks its fields up by their
  autocomplete value will not find them after a fill.)
- A tab that ever held a fill is locked on any page the browser went back or
  forward to, until it is reloaded or another page is opened. So a page that
  restores the values itself is still not readable for the agent.

Restored and duplicated tabs are opened from the address alone.

- Refused while locked: page scripts (`browser_eval`), screenshots, uploads,
  drags, right clicks and keyboard shortcuts such as copy. The flight recorder
  keeps only the tool name.
- Still working: `browser_info` (address and title), `browser_click`,
  `browser_type` and `browser_press_key` with simple selectors (`#id`, `.class`,
  `button`), so the agent can press Pay or Sign in. Typing has its own route
  (`/type`); it does not run an agent's script in the page.
- `browser_reload` loads a new document and ends the lock. The filled values are
  gone from the page then.
- If Even cannot tell which page is showing, the tab counts as locked.

## Agent scripts and fills

A script an agent ran in a page can wait there and read what Even fills later.
So Even remembers every document where an agent's script ran, in any frame and
any tab (`scripted.rs`):

- Card, code and password fills are refused on that page, and on every open tab
  of the same site, until each is reloaded. The refusal tells the agent: reload
  the tab, then fill before running page scripts.
- Some things outlive a reload: what the script stored on the site
  (localStorage, IndexedDB, cookies, caches) and a service worker of the site
  itself. Even does not clear them, because that would sign the user out. Instead
  the approval says that an agent ran scripts on this site since Even started,
  and allowances for the run are asked again. A site whose own code runs stored
  data as script can still be abused this way.
- The list is kept until Even closes, not longer.
- Ordinary clicking and typing do not count as scripts.

## Codes, passwords and details: asking once per run

The first time a run fills a code, a password or details on a site, Even asks.
"Allow for this run" covers that item on that same site until the run ends. Even
never fills without asking on a site the item is not saved for, and a run's
allowance cannot be used by another run: it belongs to the run's secret token,
not to a name the agent sends.

## Who may approve

- Card, vault, key and helper-access questions are answered by a person in
  Even's own window, or on a phone or chat the user trusted for approvals. The
  bridge refuses to answer them, whatever token the caller has.
- A phone or Telegram chat that is paired later, or was paired before this rule,
  needs one click on Allow in Even before it can answer these questions. The
  list is inside the encrypted vault. Until then its answer does nothing and the
  question stays open in Even.
- Only Even's own windows can call the app's commands (`own_ui.rs`). Agents
  cannot open Even's own addresses, `tauri:`, `file:`, `data:` or `javascript:`
  in a tab, pages cannot redirect or pop up to them, and page scripts are
  refused on them. The new tab page still works for the user.
- Agents cannot drive the Vault screen, approval cards or pairing with the
  `even_ui_*` tools. These take plain selectors only, look only at the open part
  of the window, and give the same answer for a closed part as for one that does
  not exist, so no answer depends on what a field holds.
- Even fills tabs only, never an installed Even app: the app tools have no lock.
- The question on a phone and in Telegram shows the same facts as the one in
  Even: site, amount with currency, card and last four digits, where it goes, and
  the merchant as the agent's claim. The facts come first. If they do not all fit
  in a Telegram message, it has no buttons and says to answer in Even.
- `/vault/*` needs the token Even gives each run it starts. An agent started by
  hand in a terminal has none and cannot use the Vault.

## When the keychain says no

If the user clicks Deny on the keychain prompt, or the computer has no login
keychain, the vault does not fail silently and never mints a new key over the
refusal. The Vault screen shows "Even could not use the keychain" with Retry.
When there is no vault yet, it also offers an Even passphrase: the key is
wrapped with argon2id + AES-256-GCM in `vault.key.wrapped`, mode 0600, and the
screen says so. Nothing is ever written in plain text.

Connect API keys follow the same rule: a key the keychain refuses goes into
the encrypted vault (`VaultData.api_keys`) or is refused with a clear error. It
is never written to `secrets.json` (older leftovers in that file are still read
and moved into the keychain at startup).

## Two-step setup by an agent

`even_totp_save` lets an agent store a setup key while turning on two-step
sign-in for the user. It works only when the user's own latest chat message
to that agent asked for it (2FA, two-step, authenticator, ...; routines and
agent-to-agent turns do not count) within 30 minutes, and the user approves a
card naming the site. The key is armed for redaction before anything else,
codes are generated in Even only, and no tool or screen returns the seed.

## Future: password manager connector (not built)

A 1Password or Bitwarden connector that reads only a folder or vault the user
names "Shared with Even", so the user's other items stay out of reach. Items
from it would be used the same way as Vault items (fill or broker, never
returned to an agent).

## Write-only values

Once saved, a card's number and security code never come back to an edit
form: editing loads only the holder name and billing address
(`vault_card_profile`) and shows `•••• 4242`; leaving the fields blank keeps
the stored values. Showing a number needs an explicit reveal after unlock, and
agents have no tool that returns a value.

## Finding the fields

No single hint decides. The script scores each field on its autocomplete hint,
the words in its name, id and data attributes (`accountToken`, `cvv_token`), its
label, described-by text, placeholder and nearby text, input mode, length limit
and pattern, and which card fields stand next to it. Labels are known in English,
Spanish, French, German, Portuguese, Italian, Dutch, Swahili, Arabic, Japanese
and Chinese.

- Handled: a number split over four boxes; expiry as one box, two boxes or
  drop-downs, with two or four digit years; drop-downs that are not a `<select>`;
  nested open shadow roots; inputs that reformat or redraw themselves.
- After setting a field the script reads it back. If the value did not stay, it
  types it in as separate keystrokes.
- Fields that appear late, or only once the number is in, get a short wait and a
  second pass, in the frames already approved.
- Gift card, loyalty, search, phone, IBAN and login fields do not match. Hidden,
  tiny, see-through, covered and off-screen fields are refused. The covered check
  cannot see an overlay that lets clicks through.
- A number box with no expiry or security code anywhere is refused.
- The number goes to one place: the form, or the frames of one provider, that also
  holds the expiry or the security code. Fields split over frames of the same
  provider count as one place. A lone number box next to that is skipped. If two
  places are equally likely, Even refuses and offers guided fill.
- The answer lists what was filled and what is still `empty`, so the agent can
  pick the expiry itself or tell the user.

The test data is `src-tauri/testdata/vault_e2e/recognition.json`.

### Payment frames from a provider Even does not know

The known providers are in `PSP_HOSTS` (policy.rs), each with the page
it was taken from, the provider's own. For any other https frame, the user may approve it once:

- Only at this computer (gate kind `card-desk`). It is never sent to a phone or
  Telegram, and an answer from there is refused even from a trusted one.
- The prompt names the exact host and says Even does not know this payment
  provider.
- Only "Approve once". Never pre-approved, never part of "Allow 15 min", and it
  still asks when "always ask" is off.
- Only when one such provider would complete the form. With two different unknown
  ones on a page, Even refuses.

### Guided fill

For a form Even does not recognise. The user clicks a box on the page. Even
shows, in a bar in its own window, which site that box belongs to, and fills that
one box when the user says so. Then the next one.

- An agent can ask for it (`even_card_fill` with `guided: true`), which needs an
  approval at this computer. It cannot take part: until the end the tab accepts
  no clicks, typing, scripts or screenshots from any agent.
- The user can start it from a card in the Vault screen ("Fill on this page").
  The unlock and that click are the approval.
- Only real clicks from the browser count, not ones a page script makes.
- The card's limits, the lock and the spend record are the same as for any fill.
- It ends after five minutes.

### Card checks with no charge

Some sites check a card without charging it. The agent gives the amount 0, and
the prompt says "card check, nothing charged now". It still needs approval and
uses up a one-time card.

## Agent tools (MCP server `even`, available to the assistant and helpers)

| Tool | Returns |
| --- | --- |
| `even_card_list` | `[{id, label, brand, last4, expMonth, expYear, limits, used, monthSpent, month}]` |
| `even_card_fill(tabId?, cardId, amount, currency, merchant, guided?)` | `{filled, fields, empty, reason}` |
| `even_vault_list` | `{totp: [{id, label, issuer, account, digits, period, sites}], identities: [{id, label, fields, sites}]}` |
| `even_totp_fill(tabId?, itemId)` | `{filled, fields, reason}` |
| `even_identity_fill(tabId?, identityId)` | `{filled, fields, reason}` |
| `even_totp_save(setup, site, label?)` | `{saved, item: {id, label, issuer, account, digits, period, sites}, reason}`; only in a flow the user started, after the user approves |

`fields` names field kinds (`number`, `csc`, `exp`, `name`, `postal`, `otp`, ...),
never values. No tool returns a number, CVC, seed, code or identity value.
Helpers need the `browser` tool group for all of them.

## Card fill, step by step

1. Parse amount strictly into minor units of the ISO currency; clean the
   agent-supplied merchant name (no control/bidi characters, max 80).
2. Scan every frame of the tab (fill.rs). Where each origin comes from depends
   on the OS (see "How Even reaches into pages"); ancestor chains come from
   `location.ancestorOrigins` read inside Even's isolated world.
   A page where an agent's script ran is refused here, before anyone is asked.
3. Plan (policy.rs `plan_card`): the top page must be https (or loopback
   http). A frame may receive card data only if it is the top page, the same
   site by the Public Suffix List with its private part (so two github.io,
   vercel.app or myshopify.com names are never "same site"), the https host of a
   known payment provider (`PSP_HOSTS`: Stripe, Adyen, Paystack and others), or
   a site the user listed for this card. A frame from an unknown provider can only be
   approved once, at this computer. Every ancestor must pass the same test and the
   chain must end at the top page; a frame that reports no ancestors fails
   closed. The number goes to one place only (see "Finding the fields").
4. Limits (`check_use`): expired card, used one-time card, site not in the
   card's allowed list, currency not the limits' currency, over max per use,
   over the monthly cap: refused before anyone is asked.
5. Approval: gate kind `card`. The prompt names the top origin, the card-field
   origins, the merchant (marked as the agent's wording), the amount, the card
   by label + brand + last four, and a warning when the page's visible "total"
   texts do not match the amount. It goes to the desktop card, the paired
   phone (sealed end to end) and Telegram, except for an unknown payment
   provider or a guided fill, which are answered only at this computer. No answer within 5 minutes means no.
   Bypass mode, session allowances and "always" never apply to card gates.
   Only when the user turned "always ask" off AND set both allowed sites and a
   per-use cap does an in-limit use skip the prompt (audited as approved).
6. Re-scan after approval. If the top document changed or a new card-frame
   place appeared (origin and path of the frame), refuse: the approval covered
   exactly the page shown.
7. Fill only the planned frames, in Even's isolated world, into visible,
   enabled inputs of the right kind (hidden, zero-size, transparent and
   off-screen fields never receive anything; number and code only go into
   text-like inputs). Values travel as call arguments or message replies, never
   spliced into source.
   The use is counted (monthly spend, one-time flag) and the tab is locked
   before the values are sent, so a page that stalls cannot avoid either. The
   count is undone only when Even is sure nothing was sent.
8. Audit.

The agent then clicks Pay itself. Even never submits a payment, and it cannot
control the charge: the amount is the agent's claim, and the site decides what
it charges. The approval says so and shows the page's own totals.

## Keeping values away from the agent after a fill

- The locked tab (above) is the main measure.
- Filled number, CVC and code fields get `-webkit-text-security: disc
  !important` (re-applied if the page strips it), so they show dots.
- Text going back to agents is also searched for the values Even used: card
  numbers (with spaces or dashes), codes for 5 minutes, security codes and
  saved details for 30 minutes, passwords and keys, and any valid card number
  in prompts, recordings, Telegram text and the assistant's memory log. This is
  a safety net. It finds plain text only: a value that is encoded, reversed or
  split passes. A two letter country is not searched for.
- Agents cannot click or type into the Vault screen (`data-even-private`),
  and `even_ui_snapshot` skips it.

### What is NOT protected

- The site that is filled gets the values. A dishonest site the user approved
  can keep the card, charge another amount, or show the number again.
- Data an agent's script left on a site before a reload (see "Agent scripts and
  fills").
- Amount and merchant are what the agent says. Even shows the page's own
  "total" texts next to them as a cross-check, not a guarantee.
- The merchant page legitimately shows the last four digits.
- Details (name, email, address) are filled into ordinary page fields. The tab is
  locked after the fill, but the site may show them again on its next page.
- An agent that saves a two-step setup key has already seen that key.
- After a fill an agent can still click and type on the page, so it can change an
  address or a quantity before it presses Pay.
- Anything shown or copied in the Vault screen can be kept by a screen recorder
  or a clipboard manager.
- Anything the user types into a chat goes to the model provider and the CLI's
  own session log before Even sees it. Even only cuts card numbers from its own
  memory log.
- Programs running as the user, so also an agent with a shell:
  - **The key.** On Windows and Linux any such program can ask the system for the
    vault key and open the vault. On macOS the keychain is expected to ask the user
    first; nothing helps if they click Allow. In passphrase mode the key is not
    usable from disk, but it is in Even's memory after the passphrase is typed.
  - **Clicking Approve.** On Windows, and on Linux with X11, any program running as
    the user can click Approve with no permission at all. On Wayland the desktop
    usually asks first. On macOS a program needs the Accessibility permission.
    Programs that Even starts share the permission the user gave to Even: macOS
    counts them as part of Even (measured: a small program started from a terminal
    in Even reports that it is trusted). So if Even has it, an agent's shell has it.
  - Such a program can also read another run's token from its process, or use
    browsers and chat apps outside Even.
  The Vault screen says this in plain words (`platform.rs` `limits_note`).
- Ordinary approvals (commands, tools) can still be answered over the bridge by a
  local program. Only card, vault, key and helper-access questions cannot.

## The fill test

`src-tauri/tests/vault_e2e.rs` (feature `vault-e2e`) opens a real web view, serves
the pages in `testdata/vault_e2e/pages` from local servers on different origins,
runs the real engine and reads back what landed where. CI runs it on macOS,
Windows and Ubuntu (job `vault`). To run it here:

    cargo test --locked --features vault-e2e --test vault_e2e

It uses published test cards and temporary folders, never the user's vault.

## Audit

`EntryKind::VaultOp {action, item, site, amount, detail}` in the existing
hash-chained ledger: list, unlock, add, edit, remove, reveal, limits,
approve, deny, expire, refuse, fill, grant, grant-use, revoke, hosts, restore. Items are labels plus last four. The
Vault screen's Activity tab shows them.

## Threat model summary

| Threat | Mitigation | Residual |
| --- | --- | --- |
| Prompt injection gets the agent to fill a card into an attacker field | Card data only to the top page, same site, payment providers or listed sites; ancestors checked; visible, enabled, correctly typed fields only; approval shows the exact origins | User approves a malicious top site |
| Origin spoofing with nested iframes | Origins from the browser (on Linux, from Even's isolated script); ancestors from the isolated world; every ancestor trusted; chain ends at top; empty chain refused; opaque origins refused | Renderer compromise |
| Fill into a non-payment field | Field classification + visibility + type checks; lone number box refused | Misleading labels on a trusted site; two equally likely forms are refused |
| Replay of an approval | A grant per approval bound to agent, card, site, currency and cap; one use, or at most 3 uses in 15 minutes; revocable; page re-checked after approval | A second payment of up to the same amount on the same site inside an "Allow 15 min" window, if no agent script ran there since |
| API key sent to an attacker host or program | Allowed-hosts list inside the encrypted vault; strict mode; unlisted hosts ask; Even makes the call itself | User approves a malicious host |
| Page changes during approval | Top document id and card-frame origins compared before filling | None known |
| Logs, telemetry, crash reports | Values never formatted into errors or logs; armed scrubbing on bridge output and recordings; ledger stores label + last four | Process memory |
| Pager relay | Prompt text has label + last four only and is sealed per pairing | Relay sees timing |
| Telegram | The same facts as in Even, first and never cut, or no buttons; Luhn redaction applied | Telegram servers see site, amount, last four |
| Bypass mode | Card, code, password and details questions always wait for a person | None known |
| An agent approves its own request | These questions are refused on the bridge; phones and chats must be trusted in Even first; only Even's own windows can call app commands | A program running as the user can click in Even: on Windows and X11 with no permission, on macOS with the Accessibility permission, which programs Even starts share |
| A script planted before the fill | Fills refused on scripted pages and same-site tabs until reload; the approval says scripts ran | Data the script stored on the site |
| An older vault file is put back | Save counter in the OS store; cards wait for the user | Not noticed in passphrase mode or with the DPAPI file |
| Agent reads a filled page | Fields do not come back on Back or Forward, and such a page is locked; tab locked until a new document: no page scripts, screenshots, uploads, drags or copy; recorder keeps tool names only; text searched for the values | What the site shows on its next page |
| Keychain denied or missing | Clear Retry error; no key minted over a refusal; opt-in passphrase file (0600, argon2id); never plain text | An agent with a shell could create a passphrase file first (denial of service, not disclosure) |
| Agent plants a two-step key | Only in a flow the user's own message started, plus an approval card | User approves a key for the wrong site |
| An agent clicks Approve in Even's own window | Gate cards and the Vault screen carry `data-even-private`; the UI-control tools refuse them | As above: a program running as the user |
