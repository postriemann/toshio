# Releasing

Releases go out through the Release workflow in GitHub Actions, which you run by hand. It runs every CI check, builds the native addon on each platform, stages the packages on npm, and tags the commit and creates a GitHub release. A staged version isn't public: it goes live once you approve it on npm, with 2FA.

A release publishes five packages, all at the same version:

- `toshio`, the package people install. It bundles toshio's changes to Shiki, and depends on Shiki's own packages (`@shikijs/langs`, `@shikijs/themes`, ...) for the rest.
- `toshio-darwin-arm64`, `toshio-darwin-x64`, `toshio-linux-x64-gnu` and `toshio-linux-arm64-gnu`, the native addon for each platform. `toshio` lists them as optional dependencies, and npm installs the one for the platform it's on. Elsewhere, `toshio` uses Shiki's WebAssembly engine.

## Each release

1. Bump `version` in `packages/toshio/package.json` (say to `0.2.0`), then commit and push to `main`. The platforms' packages get the same version when they're packed.
2. On GitHub, go to Actions, then Release, then Run workflow, on `main`. Tick dry run first if you want to see what would be published without staging anything.
3. When it goes green, approve the staged versions on npmjs.com, under each package's Staged tab, or with `npm stage approve <stage-id>` (`npm stage list toshio` shows the IDs). Approve the platforms' packages before `toshio`. npm asks for 2FA.

The workflow stops early if it isn't run on `main`, or if the version in `packages/toshio/package.json` already has a tag.

## The first release

Before any package exists on npm, trusted publishing can't be set up for it, so the first release authenticates with the `NPM_TOKEN` repository secret: a granular access token for your npm account that can publish new packages and can't bypass 2FA. After it, set up trusted publishing for each of the five packages on npmjs.com (Settings, then Trusted publishing, with this repository and `release.yml`), and delete the secret.

## Trying it locally

`scripts/pack-release.mjs` packs the packages from the addons it's given, and `scripts/smoke-test-release.mjs` installs them into a new project and checks that `toshio` highlights natively. CI runs both with the addon it builds:

```sh
pnpm build
node scripts/pack-release.mjs packages/engine-native/native /tmp/toshio-release --allow-missing
node scripts/smoke-test-release.mjs /tmp/toshio-release
```
