// What an agent asks of Even's own window (ui_control.rs runs this in it).
// Private parts are passed over as if they were not there: every reason for
// not doing something to one of them is the same "not found".
(op, a) => {
  const PRIVATE = "[data-even-private]";
  const LAYERS = "[role=dialog],[role=alertdialog],[role=menu],[role=listbox],[data-radix-popper-content-wrapper],[data-even-layer],.fixed.inset-0";
  const closed = (e) => !!e.closest(PRIVATE) || !!e.querySelector(PRIVATE);
  const find = () => Array.from(document.querySelectorAll(a.selector)).find((e) => !closed(e));
  // Enter runs what a list has marked. Marked and private: it is not there.
  const marked = () => !!document.querySelector(`${PRIVATE}[aria-selected="true"], ${PRIVATE} [aria-selected="true"]`);

  const mouse = (el, button) => {
    const r = el.getBoundingClientRect();
    const at = { bubbles: true, cancelable: true, composed: true, button, clientX: r.left + r.width / 2, clientY: r.top + r.height / 2 };
    const held = { ...at, buttons: button === 2 ? 2 : 1 };
    const ptr = { pointerId: 1, pointerType: "mouse", isPrimary: true };
    el.dispatchEvent(new PointerEvent("pointermove", { ...at, ...ptr, button: -1 }));
    // Menus open on the press, not on the click.
    el.dispatchEvent(new PointerEvent("pointerdown", { ...held, ...ptr }));
    if (el.dispatchEvent(new MouseEvent("mousedown", held))) el.closest("button,a[href],input,textarea,select,[tabindex]")?.focus({ preventScroll: true });
    el.dispatchEvent(new PointerEvent("pointerup", { ...at, ...ptr }));
    el.dispatchEvent(new MouseEvent("mouseup", at));
    if (button === 2) el.dispatchEvent(new MouseEvent("contextmenu", at));
    else el.click();
  };
  const press = (el, key) => {
    // Escape runs nothing: it closes what is open, and stays allowed.
    if (key !== "Escape" && marked()) return "not found";
    const code = { Enter: 13, Escape: 27, " ": 32, ArrowLeft: 37, ArrowUp: 38, ArrowRight: 39, ArrowDown: 40 }[key] ?? 0;
    const opt = { key, code: key === " " ? "Space" : key, keyCode: code, which: code, bubbles: true, cancelable: true };
    const go = el.dispatchEvent(new KeyboardEvent("keydown", opt));
    el.dispatchEvent(new KeyboardEvent("keyup", opt));
    // The browser does this itself for a key a person presses.
    if (go && (key === "Enter" || key === " ") && el.matches("button,a[href],[role=button]")) el.click();
    else if (go && key === "Enter" && el instanceof HTMLInputElement) el.form?.requestSubmit();
    return "pressed";
  };

  if (op === "click") {
    const el = find();
    if (!el) return "not found";
    if (el.matches(":disabled,[aria-disabled=true]")) return "it is switched off right now";
    el.scrollIntoView({ block: "center" });
    if (a.double) {
      mouse(el, 0);
      el.dispatchEvent(new MouseEvent("dblclick", { bubbles: true, cancelable: true }));
    } else mouse(el, a.right ? 2 : 0);
    return "clicked";
  }

  if (op === "type") {
    const el = find();
    if (!el) return "not found";
    const set = (proto) => {
      Object.getOwnPropertyDescriptor(proto, "value").set.call(el, a.text);
      el.dispatchEvent(new Event("input", { bubbles: true }));
      el.dispatchEvent(new Event("change", { bubbles: true }));
    };
    if (el instanceof HTMLSelectElement) {
      const want = a.text.trim().toLowerCase();
      const o = Array.from(el.options).find((x) => x.value.toLowerCase() === want || x.text.trim().toLowerCase() === want);
      if (!o) return "no such choice";
      a.text = o.value;
      set(HTMLSelectElement.prototype);
      return "chosen";
    }
    el.focus();
    if (el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement) set(el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype);
    else if (el.isContentEditable) {
      document.getSelection().selectAllChildren(el);
      document.execCommand("insertText", false, a.text);
    } else return "not a text field";
    if (a.submit) press(el, "Enter");
    return "typed";
  }

  if (op === "key") {
    const el = a.selector ? find() : document.activeElement ?? document.body;
    if (!el || (el !== document.body && closed(el))) return "not found";
    if (a.selector) el.focus();
    return press(el, a.key);
  }

  if (op === "commands") return window.__evenCommands?.list(a.query) ?? null;
  if (op === "command") return window.__evenCommands?.run(a.id) ?? null;

  // snapshot
  const field = /^(INPUT|TEXTAREA)$/;
  const one = (s) => document.querySelectorAll(s).length === 1;
  const own = (e) => {
    const ui = e.getAttribute("data-even-ui");
    const s = ui ? '[data-even-ui="' + ui.replace(/["\\]/g, "\\$&") + '"]' : e.id ? "#" + CSS.escape(e.id) : "";
    return s && one(s) ? s : "";
  };
  const nth = (e) => {
    let c = 1;
    for (let x = e.previousElementSibling; x; x = x.previousElementSibling) if (x.tagName === e.tagName) c++;
    return e.tagName.toLowerCase() + ":nth-of-type(" + c + ")";
  };
  const name = (n) => {
    let s = own(n);
    if (s) return s;
    s = nth(n);
    for (let p = n.parentElement; p && !one(s); p = p.parentElement) {
      const o = own(p);
      s = (o || nth(p)) + " > " + s;
    }
    return s;
  };
  const seen = [];
  const roles = ["button", "menuitem", "menuitemcheckbox", "menuitemradio", "option", "tab", "switch", "checkbox", "treeitem", "combobox"].map((r) => `[role=${r}]`);
  for (const n of document.querySelectorAll(["button", "a", "input", "textarea", "select", "[contenteditable=true]", ...roles].join(",")))
    if ((n.offsetParent || n.getClientRects().length > 0) && !closed(n)) seen.push(n);
  // What is open on top comes first: it is last in the page, and was cut off.
  // The assistant covers the window too, but it is the page, not something on it.
  const top = seen.filter((n) => n.closest(LAYERS)?.matches(":not([data-chat-drop])"));
  return [...top, ...seen.filter((n) => !top.includes(n))].slice(0, 250).map((n) => {
    const on = n.getAttribute("aria-checked") ?? n.getAttribute("aria-selected") ?? n.getAttribute("aria-expanded") ?? n.getAttribute("aria-pressed");
    const choices = n instanceof HTMLSelectElement ? Array.from(n.options, (o) => o.text.trim()).slice(0, 40) : undefined;
    return {
      selector: name(n),
      text: field.test(n.tagName) || choices || n.isContentEditable ? "" : (n.textContent || "").trim().slice(0, 100),
      tag: n.tagName.toLowerCase(),
      type: n.type || n.getAttribute("role") || null,
      ariaLabel: n.getAttribute("aria-label") || null,
      ...(on === null ? {} : { on: on === "true" }),
      ...(n.matches(":disabled,[aria-disabled=true]") ? { disabled: true } : {}),
      ...(choices ? { choices } : {}),
    };
  });
}
