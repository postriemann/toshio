import type { Rolldown } from 'tsdown'
import fs from 'node:fs/promises'
import process from 'node:process'
import fg from 'fast-glob'
import { basename, dirname, join } from 'pathe'
import { defineConfig } from 'tsdown'
import pkg from './package.json' with { type: 'json' }

/**
 * Shiki's own imports of its entries, which are toshio's entries here: `shiki/wasm`
 * stays a separate import for the `unwasm` condition, and `@shikijs/engine-native`
 * for its `browser` condition.
 */
function selfReferences(): Rolldown.Plugin {
  const entries: Record<string, string> = {
    'shiki/wasm': 'toshio/wasm',
    'toshio/wasm': 'toshio/wasm',
    '@shikijs/engine-native': 'toshio/engine/native',
  }
  return {
    name: 'toshio:self-references',
    resolveId(id, importer) {
      // Except in the entry that it is
      if (!(id in entries) || importer?.endsWith('/packages/toshio/src/engine-native.ts'))
        return null
      return { id: entries[id], external: true }
    },
  }
}

export default defineConfig({
  entry: [
    'src/index.ts',
    'src/core.ts',
    'src/core-unwasm.ts',
    'src/types.ts',
    'src/themes.ts',
    'src/langs.ts',
    'src/wasm.ts',
    'src/bundle-full.ts',
    'src/bundle-web.ts',
    'src/engine-javascript.ts',
    'src/engine-oniguruma.ts',
    'src/engine-native.ts',
    'src/engine-native-browser.ts',
    'src/textmate.ts',
  ],
  plugins: [
    selfReferences(),
  ],
  // Shiki's packages that toshio changes are bundled; the rest are Shiki's, from npm
  deps: {
    neverBundle: [
      'hast',
      ...Object.keys(pkg.dependencies),
      /^@shikijs\/(langs|themes)\//,
      /^@shikijs\/engine-oniguruma\//,
    ],
    alwaysBundle: [/^(?!hast$)/],
  },
  dts: true,
  clean: true,
  hooks: {
    'build:done': async () => {
      await fs.cp('../shiki/src/langs', './dist/langs', { recursive: true })
      await fs.cp('../shiki/src/themes', './dist/themes', { recursive: true })

      await fs.copyFile(
        './node_modules/vscode-oniguruma/release/onig.wasm',
        './dist/onig.wasm',
      )

      await fs.writeFile('dist/onig.d.mts', 'declare const binary: ArrayBuffer; export default binary;', 'utf-8')
      const langs = await fg('dist/langs/*.mjs', { absolute: true })
      await Promise.all(
        langs.map(file => fs.writeFile(
          join(dirname(file), `${basename(file, '.mjs')}.d.mts`),
          'import { LanguageRegistration } from \'@shikijs/types\';declare const reg: LanguageRegistration[];export default reg',
          'utf-8',
        )),
      )
      const themes = await fg('dist/themes/*.mjs', { absolute: true })
      await Promise.all(
        themes.map(file => fs.writeFile(
          join(dirname(file), `${basename(file, '.mjs')}.d.mts`),
          'import { ThemeRegistrationRaw } from \'@shikijs/types\';declare const reg: ThemeRegistrationRaw;export default reg',
          'utf-8',
        )),
      )

      // The addon built in this repository, where the published package finds it in
      // its platform's package (`toshio-darwin-arm64`, ...). Not published from here.
      const addon = `toshio.${process.platform}-${process.arch}.node`
      await fs.rm('./native', { recursive: true, force: true })
      if (await fs.stat(`../engine-native/native/${addon}`).then(() => true, () => false)) {
        await fs.mkdir('./native', { recursive: true })
        await fs.copyFile(`../engine-native/native/${addon}`, `./native/${addon}`)
      }
    },
  },
})
