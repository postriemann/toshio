# toshio

[Shiki](https://github.com/shikijs/shiki), with its tokenizer rewritten in Rust.

Same API, same output: toshio is Shiki v4.6.0 where grammars are compiled and run natively.
In Node.js it uses the native engine by default and highlights the same code several times
faster; elsewhere it falls back to Shiki's WebAssembly engine.

```sh
npm install toshio
```

Replace `shiki` with `toshio` in imports:

```ts
import { codeToHtml } from 'toshio'

// Native in Node.js, WebAssembly in browsers
const html = await codeToHtml('const a = 1', { lang: 'ts', theme: 'vitesse-dark' })
```

Every entry of `shiki` is there (`toshio/core`, `toshio/wasm`, `toshio/bundle/web`, ...), and
the engine can also be passed explicitly, like Shiki's other engines:

```ts
import { createHighlighterCore } from 'toshio/core'
import { createNativeEngine } from 'toshio/engine/native'

const highlighter = await createHighlighterCore({
  engine: createNativeEngine(),
  langs: [import('toshio/langs/typescript.mjs')],
  themes: [import('toshio/themes/vitesse-dark.mjs')],
})
```

Set `SHIKI_NATIVE=0` to use WebAssembly in Node.js too.

The native addon comes prebuilt for macOS (arm64 and x64) and Linux with glibc 2.35 or later
(x64 and arm64), in a package per platform that npm installs with `toshio`, like esbuild's.
On other platforms `toshio` uses WebAssembly.

## Results

Measured with Shiki's own benches (`pnpm bench`), which now include a `native` case next to
the existing ones, on an Apple M-series laptop. "WebAssembly" is Shiki's default engine,
"JavaScript" its regex-translating engine. Mean times; lower is better.

| Bench                                                            | WebAssembly | JavaScript |  **Native** |  vs WebAssembly |
| ---------------------------------------------------------------- | ----------: | ---------: | ----------: | --------------: |
| `codeToHtml`, one theme (`bench/themes`)                         |     12.5 ms |            |  **3.2 ms** |            3.9× |
| `codeToHtml`, two themes                                         |     14.1 ms |            |  **4.0 ms** |            3.5× |
| `codeToHtml`, three themes                                       |     14.9 ms |            |  **4.3 ms** |            3.5× |
| `codeToHast`, 5,000 lines with decorations (`bench/decorations`) |      252 ms |            |   **80 ms** |            3.1× |
| `codeToHast`, 20,000 lines of plain text with decorations        |     49.6 ms |            |     47.4 ms | (no tokenizing) |
| Bundled `codeToHtml` (`bench/bundle-test`)                       |     0.29 ms |    0.29 ms | **0.11 ms** |            2.7× |

`codeToTokensBase` on the samples of the 20 languages in `bench/engines`: the native engine
is the fastest on all of them, 1.3× to 68× faster than WebAssembly and 1.2× to 24× faster
than JavaScript. On common languages (`bench/engines/popular.bench.ts`):

| Language   | WebAssembly |  JavaScript |   **Native** | vs WebAssembly |
| ---------- | ----------: | ----------: | -----------: | -------------: |
| TypeScript |     1.84 ms |     1.38 ms |  **0.28 ms** |           6.6× |
| JavaScript |     5.17 ms |     3.42 ms |  **0.61 ms** |           8.5× |
| TSX        |     0.38 ms |     0.30 ms | **0.069 ms** |           5.6× |
| Vue        |     0.52 ms |     0.29 ms | **0.094 ms** |           5.6× |
| HTML       |     0.62 ms |     0.28 ms | **0.093 ms** |           6.6× |
| CSS        |     1.15 ms | **0.12 ms** |      0.23 ms |           5.0× |
| Markdown   |     1.25 ms |     0.75 ms |  **0.11 ms** |          11.6× |
| Python     |     0.16 ms |    0.061 ms | **0.022 ms** |           7.4× |
| Rust       |     0.49 ms |     0.23 ms | **0.047 ms** |          10.5× |
| Go         |     0.25 ms |     0.10 ms | **0.035 ms** |           7.2× |
| JSON       |     0.13 ms |    0.094 ms | **0.034 ms** |           3.8× |
| Shell      |     0.30 ms |     0.17 ms | **0.047 ms** |           6.3× |

The plain-text case doesn't tokenize: its time is spent applying decorations to the HAST in
JavaScript, the same code for every engine. That code allocates less than Shiki's (31 ms
instead of 40 ms with the built packages); in the bench, with three runs, it is within noise.

## How it works

Shiki tokenizes with [vscode-textmate](https://github.com/shikijs/vscode-textmate), which runs
grammar rules in JavaScript and matches their regexes with Oniguruma, compiled to
WebAssembly. Most of the time goes to regex searches: each rule's patterns are searched at
each position, through the boundary between JavaScript and WebAssembly.

toshio runs the whole loop natively ([`crates/toshio-core`](crates/toshio-core)):

- **A port of vscode-textmate.** Rules, the tokenizer, injections, themes and token metadata
  follow vscode-textmate line by line, including its quirks.
- **The same Oniguruma.** Version 6.9.8 at the revision Shiki's WebAssembly is built from,
  compiled with the same options, so every regex matches the same way.
- **Scope paths in a trie.** Tokenizing produces, per token, a node of a trie of scope
  paths. Theme attributes and selector matches are computed once per node, and scanning
  doesn't depend on the theme: several themes share one scan.
- **Fewer and cheaper regex searches**, each matching exactly like plain Oniguruma:
  - long keyword alternations are rewritten into a trie of alternatives, in the order a
    backtracking matcher tries them ([`optimize.rs`](crates/toshio-core/src/optimize.rs));
  - bytes every match needs are derived from each pattern, and a per-line byte index
    rejects most searches without running them ([`prefilter.rs`](crates/toshio-core/src/prefilter.rs));
  - each pattern is translated to a superset that a DFA can run ([`superset.rs`](crates/toshio-core/src/superset.rs)).
    One DFA pass over the line, for all patterns of a rule at once, finds where the leftmost
    match can start and which pattern can match there; Oniguruma then only confirms that
    one match. When the DFA can't decide quickly, Oniguruma searches as it would without it.

[`@shikijs/engine-native`](packages/engine-native) is the Node.js binding (napi-rs). Its
engine hands Shiki a registry that replaces vscode-textmate's, and Shiki tokenizes a whole
code string in one native call. `codeToHtml` without transformers or decorations renders the
lines natively too ([`html.rs`](crates/toshio-core/src/html.rs)), into the same string
`codeToHast` and `hast-util-to-html` would produce, without building HAST.

## Correctness

- Shiki's test suite passes with the native engine as the default.
- [`compat.test.ts`](packages/engine-native/test/compat.test.ts) checks that every bundled
  language tokenizes identically to the WebAssembly engine: tokens for two themes,
  multi-theme tokens, grammar states, scope explanations, and `codeToHtml` for one and
  several themes (also against the HAST path).
- [`check_superset`](crates/toshio-core/examples/check_superset.rs) checks that the superset
  never rules out a real match: every pattern of every bundled grammar (25,804 patterns,
  with their `\A`/`\G` variants), from every position of every line of its sample.
- The `verify` feature checks each combined-automaton answer against plain scanning.

## Development

This is Shiki's monorepo, with the Rust core in [`crates`](crates), the binding in
[`packages/engine-native`](packages/engine-native), and the published package in
[`packages/toshio`](packages/toshio), which bundles Shiki's packages that toshio changes.

Requires Rust, Node.js 24 and pnpm. The Nix flake has them all: `nix develop`.

```sh
pnpm install
pnpm build                    # all packages, including the native addon
pnpm vitest run               # Shiki's tests and the native engine's

cargo test -p toshio-core
```

The compatibility test and the engines bench read samples from
[textmate-grammars-themes](https://github.com/shikijs/textmate-grammars-themes) (CI pins
the commit, `SAMPLES_REF` in [`ci.yml`](.github/workflows/ci.yml)):

```sh
git clone https://github.com/shikijs/textmate-grammars-themes tm-grammars-themes
pnpm report-engine-js   # language list for the engines bench
pnpm bench
```

To see the result tables, run vitest with the default reporter:
`npx vitest bench bench/themes --reporter=default`.

CI ([`ci.yml`](.github/workflows/ci.yml)) runs all of this on Linux, and the tests on macOS.
[RELEASING.md](RELEASING.md) has how releases go out.

Tools for working on the core:

```sh
# Time tokenization of a sample, per regex with --features profile
cargo run --release -p toshio-core --features profile --example profile -- typescript
# Superset soundness over all grammars
cargo run --release -p toshio-core --example check_superset
# Combined automata against plain scanning on every search
cargo run --release -p toshio-core --features verify --example profile -- typescript 3
# Time to build the superset automata of a grammar
cargo run --release -p toshio-core --example build_cost -- css
```

## License

[MIT](./LICENSE), like Shiki. Oniguruma is BSD-licensed, see
[crates/toshio-core/oniguruma](crates/toshio-core/oniguruma).
