import { createHighlighter, createOnigurumaEngine } from 'shiki'
import { expect, it } from 'vitest'
import { createNativeEngine } from '../src'

it('smoke', async () => {
  const code = `const a = 1 // hi\nfunction foo<T>(x: T): string { return \`v\${x}\` }\n`
  const native = await createHighlighter({
    langs: ['ts'],
    themes: ['vitesse-dark'],
    engine: createNativeEngine(),
  })
  const wasm = await createHighlighter({
    langs: ['ts'],
    themes: ['vitesse-dark'],
    engine: createOnigurumaEngine(import('shiki/wasm')),
  })
  const a = native.codeToTokensBase(code, { lang: 'ts', theme: 'vitesse-dark' })
  const b = wasm.codeToTokensBase(code, { lang: 'ts', theme: 'vitesse-dark' })
  expect(a).toEqual(b)
  expect(native.codeToHtml(code, { lang: 'ts', theme: 'vitesse-dark' })).toEqual(wasm.codeToHtml(code, { lang: 'ts', theme: 'vitesse-dark' }))
})
