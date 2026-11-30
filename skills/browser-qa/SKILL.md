---
name: browser-qa
description: Close the loop on a UI change by driving Even's own in-app browser to verify it — open the running app, exercise the changed feature (navigate, click, type, read the DOM, screenshot), compare against the intended behavior, and iterate on the code until it actually works. Use after you implement or fix anything a user sees in a browser (a web app, a page, a component, a form, a route), before you report it done. Requires the even-browser MCP/skill (the control bridge) and the app's dev server running.
---

# Browser QA loop

Do not report a UI change as done because the code compiles. **Verify it in a
real browser first.** Even has its own in-app browser you can drive through the
`even-browser` MCP bridge, so you can write a feature and then watch it work —
navigate the running app, interact with it, read the rendered DOM, screenshot
it, and fix what's wrong — without leaving the terminal. This is the difference
between "I changed the code" and "I confirmed the user gets the result."

## Prerequisites

- **Even** is running with the `even-browser` MCP connected (so `browser_open_tab`,
  `browser_navigate`, `browser_eval`, `browser_click`, `browser_type`,
  `browser_screenshot`, `browser_info`, `browser_list_tabs` are available).
- The **dev server is running** and you know its URL. If it isn't, start it in a
  terminal pane (`npm run dev`, `vite`, `next dev`, etc.) and read the printed
  URL (commonly `http://localhost:3000`, `:5173`, `:1420`). Wait for "ready"
  before driving the browser.

## The loop

1. **Open the app.** `browser_open_tab` with the dev-server URL for the changed
   view. It returns a `tabId` — keep it and pass it to the other `browser_*`
   calls so you keep driving that exact tab even if the user switches away. Give
   the page a moment; poll `browser_info { tabId }` until the URL/title settle.

2. **Get to the thing you changed.** `browser_navigate` to the route, or
   `browser_click` / `browser_type` through the UI to reach it (open the menu,
   fill the form, press the button). Interact the way a user would.

3. **Read the actual result.** Prefer reading the DOM over eyeballing a
   screenshot for anything you can assert precisely:
   - `browser_eval` a single expression: `document.querySelector('.total')?.textContent`,
     `document.title`, `getComputedStyle(document.querySelector('#save')).backgroundColor`,
     `document.querySelectorAll('[role=row]').length`, or a wrapped IIFE
     `(()=>{ ... return ... })()` for multiple steps.
   - Check for errors the page swallowed: `window.__errors` if the app records
     them, or read a visible error/toast element.

4. **Screenshot to confirm what the eye sees.** `browser_screenshot { tabId }`
   (the tab must be the visible one). Use it for layout, spacing, color, and
   "does this look right", where a DOM assertion can't capture the visual.

5. **Compare against intent.** State the expected result explicitly, then check
   the DOM/screenshot against it. Be specific: expected text, count, color,
   route, that an element appeared/disappeared, that no error toast showed.

6. **If it's wrong, fix and re-verify — don't stop at "wrong".** Go back to the
   code, make the fix, let the dev server hot-reload (or reload with
   `browser_navigate` to the same URL / `browser_eval("location.reload()")`),
   and repeat from step 2. Loop until the observed result matches the intent.
   If you loop 3–4 times without converging, step back and reconsider the
   approach rather than trying more variations.

7. **Report with evidence.** When it works, say what you verified and how (the
   DOM value you read, the interaction you drove) and attach the final
   screenshot. "Verified: entering 2+2 and pressing = shows `4` in `.result`;
   screenshot attached" beats "done".

## Driving tips (the parts that bite)

- **One expression per `browser_eval`.** Wrap multiple statements:
  `(()=>{ const el=document.querySelector('#x'); el.click(); return el.disabled })()`.
- **Wait for async UI.** After a click that triggers a fetch/animation, poll:
  re-`browser_eval` the target until it changes, rather than asserting
  immediately. A small retry loop (check, short pause, check again) is more
  reliable than a single read.
- **Single-page apps** keep the same tab on navigation — drive via in-app links/
  buttons (`browser_click`) or `history.pushState`-style routing, not only URL
  changes.
- **Forms:** `browser_click` the field to focus it, then `browser_type`; for
  React-controlled inputs that ignore direct value sets, typing (which fires
  real input events) is what updates state.
- **Auth / data setup:** if the view needs a logged-in state or seed data, set
  it up first (sign in through the UI, or seed via the app's own API in a
  terminal) before asserting — don't assert against an empty/guest view.
- **Isolate your tab.** `browser_list_tabs` shows everything open; keep using
  your `tabId` so you don't read or drive the user's other tabs.

## When NOT to use this

Pure backend/library/CLI changes with no browser surface — verify those by
running them (tests, the CLI, an API call), not by opening a browser. This skill
is specifically for closing the loop on what a user sees rendered.
