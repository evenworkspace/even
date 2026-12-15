import type { Theme } from "../types";
import { even } from "./even";
import { materia } from "./materia";
import { graphite } from "./graphite";
import { nocturne } from "./nocturne";
import { neonCoast, evergreenChristmas } from "./ambient";
import {
  tokyomidnight,
  polar,
  macchiato,
  onyx,
  retrobox,
  solar,
} from "./editors";
import {
  antler,
  fluid,
  aura,
  octo,
  spectre,
  vector,
  northstar,
  strap,
  atlas,
  slate,
  tangerine,
  glyph,
} from "./systems";

export const DEFAULT_THEME_ID = "even";

// Order = display order in the picker (grouped by `group`). `even` is always
// first (the default). Theme names are intentionally distinct from the design
// systems that inspired them (trademark safety); see /licenses.md for sources,
// licenses, and credits.
export const PRESETS: Theme[] = [
  // even's own identity
  even,
  // design systems
  materia,
  graphite,
  antler,
  fluid,
  aura,
  octo,
  spectre,
  vector,
  northstar,
  strap,
  atlas,
  slate,
  tangerine,
  glyph,
  // editor / color schemes
  nocturne,
  tokyomidnight,
  polar,
  macchiato,
  onyx,
  retrobox,
  solar,
  // ambient: gradient surfaces, motion, ambient effect and component styling
  neonCoast,
  evergreenChristmas,
];
