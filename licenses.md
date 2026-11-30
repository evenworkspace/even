# Theme licenses and credits

Even's theming feature ships preset themes that are *inspired by* well-known
open-source design systems and editor color schemes. This document records the
sources, their licenses, and the principles we follow to stay clear of copyright
and trademark issues.

## Principles

- **Color values are not copyrightable.** A palette is a set of facts (hex
  values, radii, font-family names). Even's presets reproduce or approximate
  those values; they do not copy any source's code, assets, or documentation.
- **Names are distinct.** Every preset has an original name that does not use
  another project's trademark (e.g. the Material-inspired theme is "Materia",
  the Tokyo Night-inspired one is "Tokyo Midnight"). Descriptions use
  nominative, descriptive phrasing ("inspired by X") only.
- **No affiliation or endorsement** is claimed with any named project or
  company. All trademarks are the property of their respective owners.
- **Fonts ship via their own open licenses** (loaded from Google Fonts). The
  brand mono fallback ("MesloLGS Nerd Font") is the user's locally installed
  font; Even does not redistribute it. Even does bundle one font: "Symbols Nerd
  Font Mono" (MIT), used purely as a per-glyph fallback so the terminal and code
  editor never show missing-glyph boxes for powerline / git / devicon glyphs.
- **Custom themes** uploaded by users are their own; Even stores them locally.

## The downloadable theme pack

`themes/` builds a 100-theme pack published at even.dev/themes. It is NOT
bundled into Even: it installs through the ordinary custom-theme import, and
users choose whether to download it at all. It follows the same principles as
the presets above, and the build refuses to emit a theme that breaks them:

- every theme has an original name and credits its source as "Inspired by X";
- only published color values, radii and font-family names are reproduced;
- fonts load from Google Fonts under their own licenses, and each theme's
  stylesheet URL is checked to request only families that theme actually names;
- no icons are redistributed — themes select among the icon sets Even already
  bundles.

The sources are recorded in each theme's `author` field and listed on the
gallery page. Trademarks belong to their respective owners.

## Preset themes

| Even theme | Inspired by | Source license |
|---|---|---|
| Even | Even's own identity | Proprietary, Even |
| Materia | Material Design 3 (Google) | Apache-2.0 |
| Graphite | IBM Carbon | Apache-2.0 |
| Antler | Ant Design | MIT |
| Fluid | Microsoft Fluent | MIT |
| Aura | Chakra UI | MIT |
| Octo | GitHub Primer | MIT |
| Spectre | Vercel Geist | MIT (Apache-2.0 for Geist font) |
| Vector | Linear (app aesthetic) | Inspiration only; no code used |
| North Star | Shopify Polaris | Polaris is under a custom OSS license; only color values referenced |
| Strap | Bootstrap | MIT |
| Atlas | Atlassian Design System | Apache-2.0 |
| Slate | shadcn/ui + Radix Colors | MIT |
| Tangerine | Teenage Engineering (aesthetic) | Inspiration only; color values referenced, no assets or trademarks used |
| Glyph | Nothing (aesthetic) | Inspiration only; color values referenced, no assets or trademarks used |
| Nocturne | Dracula | MIT |
| Tokyo Midnight | Tokyo Night | MIT |
| Polar | Nord | MIT |
| Macchiato | Catppuccin | MIT |
| Onyx | One Dark (Atom) | MIT |
| Retrobox | Gruvbox | MIT |
| Solar | Solarized | MIT |

## Fonts (loaded from Google Fonts)

| Font | License |
|---|---|
| Roboto, Roboto Mono | Apache-2.0 |
| IBM Plex Sans, IBM Plex Mono | SIL Open Font License 1.1 |
| Inter | SIL Open Font License 1.1 |
| JetBrains Mono | SIL Open Font License 1.1 |
| Fira Code | SIL Open Font License 1.1 |
| Source Sans 3, Source Code Pro | SIL Open Font License 1.1 |
| Public Sans | SIL Open Font License 1.1 |
| Space Grotesk, Space Mono | SIL Open Font License 1.1 |
| Segoe UI | System font (not redistributed; used as a fallback stack) |

## Bundled font (redistributed with the app)

| Font | Use | License |
|---|---|---|
| Symbols Nerd Font Mono (Nerd Fonts project, Ryan L McIntyre) | Terminal + code-editor glyph fallback so no icon is ever missing | MIT |

The file lives at `public/fonts/SymbolsNerdFontMono-Regular.woff2`; its MIT license text is kept alongside it at `public/fonts/SymbolsNerdFont-LICENSE.txt`. It is appended last in every mono font stack, so a theme's own mono font renders normal text and only glyphs it lacks fall back to this font.

## Icon sets

Alternate icon systems are rendered on demand via Iconify; each set keeps its
own open license:

| Set | License |
|---|---|
| Lucide | ISC |
| Material Symbols | Apache-2.0 |
| Phosphor | MIT |
| Tabler | MIT |
| Carbon | Apache-2.0 |
| Ant Design Icons | MIT |

The default icon set ("hugeicons", `@hugeicons/core-free-icons`) is bundled with
the app under its existing license.

---
If you believe a name or value here raises a concern, open an issue and we will
adjust it promptly.
