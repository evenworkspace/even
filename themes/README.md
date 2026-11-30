# Even theme pack

100 themes for Even, each drawn from a real design system, published at
**even.dev/themes** and installed through Even's ordinary custom-theme import.
Nothing here ships inside the app.

## Build

```sh
node themes/build.mjs
```

Emits into `landing/`:

| path | what |
|---|---|
| `theme-pack/even-themes.json` | the whole pack as one array — installs in a single import |
| `theme-pack/<id>.json` | one file per theme, for cherry-picking |
| `theme-pack/manifest.json` | names, sources, swatches — the gallery's data |
| `themes.html` | the gallery page served at `/themes` |

The pack assets live in `theme-pack/`, not `themes/`, so Cloudflare Pages never
has to choose between a directory and `themes.html` for the `/themes` route.

## Authoring

`src/batch-0*.mjs` hold the themes; `src/corpus.mjs` concatenates them. Each
entry is written COMPACTLY — the ~18 colors per mode that actually carry a
system's identity — and `build.mjs` expands that into the 33-token set the
engine wants, deriving foregrounds that sit on saturated fills by contrast so
text is never illegible.

A theme varies four axes, not one: `light`/`dark` palettes, `fonts`
(sans/mono/optional display, plus the Google Fonts URL), `icons.set`, and shape
(`radius`, `shadow`, `borderWidth`, `controls` typography).

Usable icon sets are `hugeicons`, `lucide`, `phosphor`, `material-symbols`,
`carbon`, `tabler`, `ant-design`. Even's `IconSet` type also lists `fluent` and
`remix`, but neither maps nor bundles any icon, so a theme using one would
silently render the default set — the build rejects them.

## What the build refuses to ship

- a theme Even's own importer would reject (the same required fields)
- a non-hex color, or a duplicate id
- body text below 4.5:1, or muted text and fills below 3:1, in either mode
- **two themes that read alike** — primaries are compared in OKLab and scored
  together with surface distance, radius, icon set and font stack, so a shared
  brand color is fine only when something else genuinely separates the two

That last check is why several themes here differ from a literal reading of
their source: real design systems cluster hard on "blue on white", and a pack of
near-duplicates would be worse than a smaller one. Where a system had a second
authentic color, the build pushed it there (Elastic's pink over its blue);
otherwise shape or icon language carries the difference.

`src/lib/themes/pack.test.ts` re-checks the built pack against Even's *real*
`validateTheme`, so the app and the pack cannot drift apart.
