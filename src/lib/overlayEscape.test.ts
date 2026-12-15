import { expect, it, vi } from "vitest";
import { escapePressed, pushEscape } from "@/lib/overlay";

it("Escape closes the dialog opened last, and only that one", () => {
  const listen = vi.fn();
  vi.stubGlobal("window", { addEventListener: listen, removeEventListener: listen });
  const key = (over = {}) => ({ key: "Escape", defaultPrevented: false, isComposing: false, preventDefault: vi.fn(), ...over });
  const under = { current: vi.fn() };
  const top = { current: vi.fn() };
  const offUnder = pushEscape(under);
  const offTop = pushEscape(top);
  escapePressed(key());
  expect(top.current).toHaveBeenCalledTimes(1);
  expect(under.current).not.toHaveBeenCalled();
  // A menu inside used the key, or a word is being composed.
  escapePressed(key({ defaultPrevented: true }));
  escapePressed(key({ isComposing: true }));
  escapePressed(key({ key: "Enter" }));
  expect(top.current).toHaveBeenCalledTimes(1);
  offTop();
  escapePressed(key());
  expect(under.current).toHaveBeenCalledTimes(1);
  offUnder();
  escapePressed(key());
  expect(listen.mock.calls.map((c) => c[0])).toEqual(["keydown", "keydown"]);
});
