// The Even theme pack: 100 themes, each drawn from a real design system.
//
// Naming follows licenses.md: every theme carries an ORIGINAL name that does not
// use anyone's trademark, and credits its source descriptively ("Inspired by X").
// Palettes reproduce or approximate published color values, which are facts; no
// code, asset, or documentation is copied, and no affiliation is claimed.
//
// Each entry is authored COMPACTLY — the colors that actually carry a system's
// identity — and themes/build.mjs expands them into the full 33-token set,
// derives legible foregrounds, and refuses to build if two themes read alike.
//
// Fields: id, name, by (source), desc, radius, shadow?, borderWidth?, controls?,
// fonts, fontImport?, icons, light{}, dark{}.
// Mode keys: bg, fg, primary (required) + card, popover, secondary, muted,
// mutedFg, accent, accentFg, border, input, ring, destructive, success, warning,
// info, sidebar, sidebarAccent, sidebarBorder, primaryFg, cardFg (all optional).
//
// Usable icon sets: hugeicons, lucide, phosphor, material-symbols, carbon,
// tabler, ant-design. (Even declares `fluent` and `remix` too, but neither maps
// or bundles any icon, so a theme using them would silently show the defaults.)

import { BATCH as b1 } from "./batch-01.mjs";
import { BATCH as b2 } from "./batch-02.mjs";
import { BATCH as b3 } from "./batch-03.mjs";
import { BATCH as b4 } from "./batch-04.mjs";
import { BATCH as b5 } from "./batch-05.mjs";
import { BATCH as b6 } from "./batch-06.mjs";

export const CORPUS = [...b1, ...b2, ...b3, ...b4, ...b5, ...b6];
