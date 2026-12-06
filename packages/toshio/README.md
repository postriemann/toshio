# toshio

[Shiki](https://shiki.style), with its tokenizer rewritten in Rust.

toshio is Shiki v4.6.0 with the same API and the same output, where grammars are compiled and
run natively. In Node.js it highlights several times faster; elsewhere, and on platforms
without a prebuilt addon, it uses Shiki's WebAssembly engine.

```sh
npm install toshio
```

Replace `shiki` with `toshio` in imports:

```ts
import { codeToHtml } from 'toshio'

const html = await codeToHtml('const a = 1', { lang: 'ts', theme: 'vitesse-dark' })
```

Every entry of `shiki` is there: `toshio/core`, `toshio/wasm`, `toshio/langs`, `toshio/themes`,
`toshio/engine/javascript`, `toshio/engine/oniguruma`, `toshio/bundle/web`, ... The native
engine can also be passed explicitly:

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

The native addon comes in a package per platform, which npm installs with `toshio`: macOS
(arm64 and x64) and Linux with glibc 2.35 or later (x64 and arm64).

See [the repository](https://github.com/postriemann/toshio) for how it works, and
benchmarks.
