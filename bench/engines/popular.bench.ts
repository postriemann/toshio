import type { BundledLanguage } from 'shiki'
import fs from 'node:fs/promises'
import { createJavaScriptRegexEngine } from '@shikijs/engine-javascript'
import { createNativeEngine } from '@shikijs/engine-native'
import { createHighlighter, createOnigurumaEngine } from 'shiki'
import { it } from 'vitest'

const langs: BundledLanguage[] = [
  'typescript',
  'javascript',
  'tsx',
  'python',
  'html',
  'css',
  'markdown',
  'rust',
  'go',
  'json',
  'vue',
  'shellscript',
]
const samples = await Promise.all(langs.map(lang => fs.readFile(new URL(`../../tm-grammars-themes/samples/${lang}.sample`, import.meta.url), 'utf-8')))
const shikiJs = await createHighlighter({
  langs,
  themes: ['vitesse-dark'],
  engine: createJavaScriptRegexEngine(),
})
const shikiWasm = await createHighlighter({
  langs,
  themes: ['vitesse-dark'],
  engine: createOnigurumaEngine(() => import('shiki/wasm')),
})
const shikiNative = await createHighlighter({
  langs,
  themes: ['vitesse-dark'],
  engine: createNativeEngine(),
})

for (const lang of langs) {
  it(lang, async ({ bench: b }) => {
    const code = samples[langs.indexOf(lang)]
    await b.compare(
      b('js', () => { shikiJs.codeToTokensBase(code, { lang, theme: 'vitesse-dark' }) }),
      b('wasm', () => { shikiWasm.codeToTokensBase(code, { lang, theme: 'vitesse-dark' }) }),
      b('native', () => { shikiNative.codeToTokensBase(code, { lang, theme: 'vitesse-dark' }) }),
    )
  })
}
