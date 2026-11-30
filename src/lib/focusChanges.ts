// Reveal + expand the left-sidebar "Changes" (source-control) section and briefly
// highlight the pending files. Used by the top-bar git chip and the CI panel's
// git line — committed-but-not-pushed / uncommitted counts open source control
// in-app, not the browser (only the CI pill opens the browser).
export function focusChangesPanel() {
  window.dispatchEvent(new CustomEvent("even:focus-changes"));
}
