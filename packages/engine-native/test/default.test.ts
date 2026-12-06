import { createHighlighter } from 'shiki'
import { expect, it, vi } from 'vitest'
import { NativeGrammar } from '../src'

it('is the default engine of `shiki` in Node.js', async () => {
  using highlighter = await createHighlighter({
    langs: ['ts'],
    themes: ['vitesse-dark'],
  })
  expect(highlighter.getLanguage('ts')).toBeInstanceOf(NativeGrammar)
})

it('renders `codeToHtml` natively when no transformer is involved', async () => {
  using highlighter = await createHighlighter({
    langs: ['ts'],
    themes: ['vitesse-dark', 'vitesse-light'],
  })
  const renderHtml = vi.spyOn(NativeGrammar.prototype, 'renderHtml')
  const code = 'const a = 1 < 2 && "x"\n\n  let b'
  const html = highlighter.codeToHtml(code, { lang: 'ts', theme: 'vitesse-dark' })
  expect(renderHtml).toHaveBeenCalledTimes(1)
  expect(renderHtml.mock.results[0]).toMatchObject({
    type: 'return',
    value: expect.stringContaining('<span class="line">'),
  })
  expect(highlighter.codeToHtml(code, {
    lang: 'ts',
    theme: 'vitesse-dark',
    transformers: [{}],
  })).toBe(html)
  expect(renderHtml).toHaveBeenCalledTimes(1)
  highlighter.codeToHtml(code, {
    lang: 'ts',
    themes: { light: 'vitesse-light', dark: 'vitesse-dark' },
  })
  expect(renderHtml).toHaveBeenCalledTimes(2)
  expect(renderHtml.mock.results[1]).toMatchObject({
    type: 'return',
    value: expect.stringContaining('--shiki-dark'),
  })
  renderHtml.mockRestore()
})
