import type { BundledLanguage } from 'shiki'
import fs from 'node:fs'
import { bundledLanguages, createHighlighter, createOnigurumaEngine } from 'shiki'
import { describe, expect, it } from 'vitest'
import { createNativeEngine } from '../src'

// Clone https://github.com/shikijs/textmate-grammars-themes to `tm-grammars-themes` at the repository root
const samplesDir = new URL('../../../tm-grammars-themes/samples/', import.meta.url)
const hasSamples = fs.existsSync(samplesDir)

const langs = hasSamples
  ? (Object.keys(bundledLanguages) as BundledLanguage[]).filter(lang => fs.existsSync(new URL(`${lang}.sample`, samplesDir)))
  : []

describe.skipIf(!hasSamples)('native engine matches the WebAssembly engine', async () => {
  const themes = ['vitesse-dark', 'github-light'] as const
  const native = hasSamples
    ? await createHighlighter({
        langs,
        themes: [...themes],
        engine: createNativeEngine(),
      })
    : undefined!
  const wasm = hasSamples
    ? await createHighlighter({
        langs,
        themes: [...themes],
        engine: createOnigurumaEngine(import('shiki/wasm')),
      })
    : undefined!

  it.each(langs)('%s', (lang) => {
    const code = fs.readFileSync(new URL(`${lang}.sample`, samplesDir), 'utf-8')

    for (const theme of themes) {
      expect(native.codeToTokensBase(code, { lang, theme })).toEqual(wasm.codeToTokensBase(code, { lang, theme }))
    }

    const options = {
      lang,
      themes: { light: themes[1], dark: themes[0] },
    }
    expect(native.codeToTokensWithThemes(code, options)).toEqual(wasm.codeToTokensWithThemes(code, options))

    const state = native.getLastGrammarState(code, { lang, theme: themes[0] })
    expect(state.getScopes()).toEqual(wasm.getLastGrammarState(code, { lang, theme: themes[0] }).getScopes())

    // `codeToHtml` is rendered natively; with a transformer it goes through HAST
    const htmlOptions = [
      { lang, theme: themes[0] },
      {
        lang,
        themes: { light: themes[1], dark: themes[0] },
      },
      {
        lang,
        themes: { light: themes[1], dark: themes[0] },
        defaultColor: false,
        cssVariablePrefix: '--s-',
      },
    ] as const
    for (const o of htmlOptions) {
      const html = native.codeToHtml(code, o)
      expect(html).toBe(wasm.codeToHtml(code, o))
      expect(html).toBe(native.codeToHtml(code, {
        ...o,
        transformers: [{}],
      }))
    }

    const explained = { lang, theme: themes[0], includeExplanation: true } as const
    const lines = code.split('\n').slice(0, 20).join('\n')
    expect(native.codeToTokensBase(lines, explained)).toEqual(wasm.codeToTokensBase(lines, explained))
  })
})
