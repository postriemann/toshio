import { createHighlighter } from 'shiki'
import { expect, it } from 'vitest'
import { NativeGrammar } from '../src'

it('is the default engine of `shiki` in Node.js', async () => {
  using highlighter = await createHighlighter({
    langs: ['ts'],
    themes: ['vitesse-dark'],
  })
  expect(highlighter.getLanguage('ts')).toBeInstanceOf(NativeGrammar)
})
