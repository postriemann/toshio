import type {
  CodeToHastOptions,
  GrammarState,
  ShikiPrimitive,
  ThemeRegistrationResolved,
} from '@shikijs/types'
import type { IRawTheme, StateStack } from '@shikijs/vscode-textmate'
import type { Element } from 'hast'
import { getGrammarStack } from '@shikijs/primitive'
import { INITIAL } from '@shikijs/vscode-textmate'
import { toHtml } from 'hast-util-to-html'
import { applyColorReplacements, isNoneTheme, isPlainLang, resolveColorReplacements } from '../utils'
import { DEFAULT_COLOR_LIGHT_DARK } from '../utils/constants'
import { preProperties } from './code-to-hast'
import { themesInOrder, themesRoot } from './code-to-tokens'

/**
 * The part of a native engine's grammar (`@shikijs/engine-native`) that renders HTML.
 */
interface NativeHtmlGrammar {
  name: string
  renderHtml: (
    code: string,
    themes: IRawTheme[],
    colors: string[][],
    variants: string[],
    prevState: StateStack,
    options: {
      maxLineLength: number
      timeLimit: number
      multiple: boolean
      defaultColor: boolean
      cssVariablePrefix: string
      mergeWhitespaces: boolean
    },
  ) => string | null
  stateAfter: (code: string, prevState: StateStack, maxLineLength: number, timeLimit: number) => StateStack
  colorMapOf: (theme: IRawTheme) => string[]
}

const CODE_END = '</code></pre>'

/**
 * `codeToHtml` rendered by a native engine, for the options it renders like `codeToHast`
 * would: no transformers or decorations, the classic structure, merged whitespace.
 *
 * Returns `undefined` otherwise, including for options that are invalid: the regular
 * path then throws its usual errors.
 */
export function nativeCodeToHtml(
  primitive: ShikiPrimitive,
  code: string,
  options: CodeToHastOptions,
): string | undefined {
  if (options.transformers?.length || options.decorations?.length)
    return
  if ((options.structure && options.structure !== 'classic') || options.mergeWhitespaces === 'never' || options.mergeSameStyleTokens)
    return
  if (Object.keys(options.meta || {}).some(key => !key.startsWith('_')))
    return
  const lang = primitive.resolveLangAlias(options.lang || 'text')
  if (isPlainLang(lang) || lang === 'ansi')
    return

  try {
    return render(primitive, code, options)
  }
  catch {}
}

function render(primitive: ShikiPrimitive, code: string, options: CodeToHastOptions): string | undefined {
  const {
    tokenizeMaxLineLength = 0,
    tokenizeTimeLimit = 500,
  } = options

  let themes: { variant: string, theme: ThemeRegistrationResolved }[]
  let root: { fg: string, bg: string, themeName: string, rootStyle: string | undefined }
  let defaultColor = false
  let cssVariablePrefix = ''

  if ('themes' in options) {
    const {
      defaultColor: defaultColorOption = 'light',
      colorsRendering = 'css-vars',
    } = options
    if (colorsRendering !== 'css-vars' || defaultColorOption === DEFAULT_COLOR_LIGHT_DARK)
      return
    const ordered = themesInOrder(options)
    if (!ordered.length || ordered.some(t => isNoneTheme(t.theme)))
      return
    if (defaultColorOption && !ordered.some(t => t.color === defaultColorOption))
      return
    themes = ordered.map(t => ({
      variant: t.color,
      theme: primitive.getTheme(t.theme),
    }))
    root = themesRoot(options, ordered, themes.map(t => t.theme))
    defaultColor = !!defaultColorOption
    cssVariablePrefix = options.cssVariablePrefix ?? '--shiki-'
  }
  else if ('theme' in options) {
    if (isNoneTheme(options.theme))
      return
    const theme = primitive.getTheme(options.theme)
    const replacements = resolveColorReplacements(options.theme, options)
    themes = [
      { variant: '', theme },
    ]
    root = {
      fg: applyColorReplacements(theme.fg, replacements),
      bg: applyColorReplacements(theme.bg, replacements),
      themeName: theme.name,
      rootStyle: undefined,
    }
  }
  else {
    return
  }

  const grammar = primitive.getLanguage(options.lang || 'text') as unknown as Partial<NativeHtmlGrammar>
  if (typeof grammar.renderHtml !== 'function' || Object.hasOwn(grammar, 'tokenizeLine') || Object.hasOwn(grammar, 'tokenizeLine2'))
    return
  const native = grammar as NativeHtmlGrammar

  const state = options.grammarState as GrammarState | undefined
  if (state && (state.lang !== native.name || !themes.every(t => state.themes.includes(t.theme.name))))
    return
  const initialStack = state
    ? getGrammarStack(state, themes[0].theme.name) ?? INITIAL
    : options.grammarContextCode != null
      ? native.stateAfter(options.grammarContextCode, INITIAL, tokenizeMaxLineLength, tokenizeTimeLimit)
      : INITIAL

  const colors = themes.map(({ theme }) => {
    const replacements = resolveColorReplacements(theme, options)
    const colorMap = native.colorMapOf(theme)
    // `Array.from()` also fills the hole at index 0, which `map()` would keep
    return Array.from(colorMap, c => applyColorReplacements(c, replacements) || '')
  })
  const lines = native.renderHtml(code, themes.map(t => t.theme), colors, themes.map(t => t.variant), initialStack, {
    maxLineLength: tokenizeMaxLineLength,
    timeLimit: tokenizeTimeLimit,
    multiple: 'themes' in options,
    defaultColor,
    cssVariablePrefix,
    mergeWhitespaces: options.mergeWhitespaces !== false,
  })
  if (lines === null)
    return

  // The `<pre>` element as `tokensToHast` builds it, serialized empty
  const pre: Element = {
    type: 'element',
    tagName: 'pre',
    properties: preProperties({
      ...options,
      ...root,
      rootStyle: options.rootStyle === false
        ? false
        : options.rootStyle ?? root.rootStyle,
    }),
    children: [
      {
        type: 'element',
        tagName: 'code',
        properties: {},
        children: [],
      },
    ],
  }
  const shell = toHtml(pre)
  return shell.slice(0, -CODE_END.length) + lines + CODE_END
}
