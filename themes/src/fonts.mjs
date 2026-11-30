// Shared font stacks for the theme pack.
//
// Every stack ends in a system fallback, so a theme still renders correctly with
// no network — the Google Fonts stylesheet is an enhancement, never a
// dependency. `imp()` builds the matching stylesheet URL; pass the families a
// theme actually names so a theme never downloads a font it does not use.

const SYS = 'system-ui, -apple-system, "Segoe UI", sans-serif';
const SERIF = 'Georgia, "Times New Roman", serif';
const MONO = 'ui-monospace, SFMono-Regular, Menlo, monospace';

/** A sans stack: `sans("Inter")` -> '"Inter", system-ui, …'. */
export const sans = (f) => `"${f}", ${SYS}`;
export const serif = (f) => `"${f}", ${SERIF}`;
export const mono = (f) => `"${f}", ${MONO}`;

/**
 * Google Fonts stylesheet for the given families.
 * `imp(["Inter", [400,500,600,700]], ["JetBrains Mono", [400,500]])`
 */
export const imp = (...families) =>
  "https://fonts.googleapis.com/css2?" +
  families
    .map(([name, weights]) => `family=${name.replace(/ /g, "+")}:wght@${weights.join(";")}`)
    .join("&") +
  "&display=swap";

// Weight sets used repeatedly.
export const W_UI = [400, 500, 600, 700];
export const W_MONO = [400, 500];
