# Contributing to Even

Thanks for helping. Bug reports, fixes, new Even Connect connectors, Linux and Windows fixes, and docs are all welcome.

## Before you start

- **Small fixes:** just open a pull request.
- **Bigger changes** (new features, new panes, protocol or policy changes): open an issue first so we can agree on the approach before you spend time on it.
- **Security issues:** do not open a public issue. Follow [SECURITY.md](SECURITY.md).

## Development setup

See "Building from source" in the [README](README.md). Before you push, run:

```bash
npm test
npm run connect:test
npm run build
cd src-tauri && cargo check && cargo test --lib
```

CI runs the same checks on every pull request.

## Pull requests

- Keep each PR focused on one change. Separate refactors from behavior changes.
- Add or update tests for behavior you change.
- UI changes: include a screenshot or a short recording.
- Commit messages follow `type(scope): summary`, for example `fix(browser): keep tab order after restore`.

## Sign off your commits (DCO)

Every commit must carry a `Signed-off-by` line certifying the [Developer Certificate of Origin](https://developercertificate.org/): that you wrote the change or otherwise have the right to submit it under this project's license.

```bash
git commit -s -m "fix(terminal): ..."
```

By contributing you also agree that the project maintainer may distribute your contribution under the project's current license (FSL-1.1-ALv2) and any future license the project adopts, including its Apache 2.0 future license.

## Adding an Even Connect connector

Connectors live in `even-connect/connectors/<service>/`. Copy a similar existing connector, validate it against `even-connect/schema/`, and run `npm run connect:test`. Never commit real API keys, even in examples.
