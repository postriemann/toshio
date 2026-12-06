import type {
  Grammar,
  ThemedToken,
  ThemeRegistrationResolved,
  TokenizeWithThemeOptions,
} from '@shikijs/types'
import type { FontStyle, IRawTheme, StateStack } from '@shikijs/vscode-textmate'
import { EncodedTokenMetadata } from '@shikijs/vscode-textmate'
import { applyColorReplacements, splitLines } from '../utils'

/**
 * A grammar from a native engine (see `RegexEngine.createSyncRegistry`), which can
 * tokenize a whole code string in one call.
 */
export interface NativeGrammar {
  tokenizeCode: (
    code: string,
    themes: IRawTheme[],
    prevState: StateStack | null | undefined,
    maxLineLength: number,
    timeLimit: number,
  ) => { lines: Uint32Array[], colorMaps: string[][], stack: StateStack }
  stateAfter: (code: string, prevState: StateStack | null | undefined, maxLineLength: number, timeLimit: number) => StateStack
  /** Binary tokens of the last tokenized line, with the attributes of another theme */
  rethemeLastLine: (theme: IRawTheme) => Uint32Array
  /** The color map of a theme; don't mutate */
  colorMapOf: (theme: IRawTheme) => string[]
}

/** Token count of a line left untokenized because of `tokenizeMaxLineLength` */
const LONG_LINE = 0xFFFFFFFF

export function isNativeGrammar(grammar: Grammar): grammar is Grammar & NativeGrammar {
  return typeof (grammar as Partial<NativeGrammar>).tokenizeCode === 'function'
}

/**
 * Whether the line tokenizers of a grammar were replaced on the instance (for example
 * to observe them); tokenizing in one call would bypass them.
 */
export function hasOwnLineTokenizers(grammar: Grammar): boolean {
  return Object.hasOwn(grammar, 'tokenizeLine') || Object.hasOwn(grammar, 'tokenizeLine2')
}

function resolveColors(colorMap: string[], replacements: Record<string, string | undefined>): string[] {
  const colors = Array.from<string>({ length: colorMap.length })
  for (let i = 1; i < colorMap.length; i++)
    colors[i] = applyColorReplacements(colorMap[i], replacements)
  return colors
}

function toThemedTokens(code: string, data: Uint32Array, colors: string[], withTokenType: boolean): ThemedToken[][] {
  const lines: ThemedToken[][] = []
  let p = 0
  while (p < data.length) {
    const lineStart = data[p]
    const lineLength = data[p + 1]
    const count = data[p + 2]
    p += 3
    if (count === LONG_LINE) {
      lines.push([
        {
          content: code.slice(lineStart, lineStart + lineLength),
          offset: lineStart,
          color: '',
          fontStyle: 0,
        },
      ])
      continue
    }
    const tokens: ThemedToken[] = []
    for (let j = 0; j < count; j++, p += 2) {
      const start = data[p]
      const end = j + 1 < count
        ? data[p + 2]
        : lineLength
      if (start === end)
        continue
      const metadata = data[p + 1]
      const token: ThemedToken = {
        content: code.slice(lineStart + start, lineStart + end),
        offset: lineStart + start,
        color: colors[EncodedTokenMetadata.getForeground(metadata)],
        fontStyle: EncodedTokenMetadata.getFontStyle(metadata) as FontStyle,
      }
      if (withTokenType)
        token.type = EncodedTokenMetadata.getTokenType(metadata)
      tokens.push(token)
    }
    lines.push(tokens)
  }
  return lines
}

function binaryToThemedTokens(line: string, lineOffset: number, binary: Uint32Array, colors: string[]): ThemedToken[] {
  const tokens: ThemedToken[] = []
  const count = binary.length / 2
  for (let j = 0; j < count; j++) {
    const start = binary[2 * j]
    const end = j + 1 < count
      ? binary[2 * j + 2]
      : line.length
    if (start === end)
      continue
    const metadata = binary[2 * j + 1]
    tokens.push({
      content: line.substring(start, end),
      offset: lineOffset + start,
      color: colors[EncodedTokenMetadata.getForeground(metadata)],
      fontStyle: EncodedTokenMetadata.getFontStyle(metadata) as FontStyle,
    })
  }
  return tokens
}

/**
 * Tokenize `code` for each of `themes`, scanning it once.
 *
 * Gives the same tokens as Shiki's per-line loop over `tokenizeLine2()` once per theme.
 */
export function tokenizeNative(
  grammar: Grammar & NativeGrammar,
  code: string,
  themes: ThemeRegistrationResolved[],
  colorReplacements: Record<string, string | undefined>[],
  initialStack: StateStack,
  options: TokenizeWithThemeOptions,
): { tokens: ThemedToken[][][], stack: StateStack } {
  const {
    tokenizeMaxLineLength = 0,
    tokenizeTimeLimit = 500,
    includeExplanation = false,
  } = options

  if (hasOwnLineTokenizers(grammar))
    return tokenizeNativePerLine(grammar, code, themes, colorReplacements, initialStack, options)

  const result = grammar.tokenizeCode(code, themes, initialStack, tokenizeMaxLineLength, tokenizeTimeLimit)
  return {
    tokens: result.lines.map((data, i) => toThemedTokens(
      code,
      data,
      resolveColors(result.colorMaps[i], colorReplacements[i]),
      includeExplanation === 'tokenType',
    )),
    stack: result.stack,
  }
}

/**
 * Line by line through `grammar.tokenizeLine2()` for the first theme (the active one);
 * the other themes reuse that scan.
 */
function tokenizeNativePerLine(
  grammar: Grammar & NativeGrammar,
  code: string,
  themes: ThemeRegistrationResolved[],
  colorReplacements: Record<string, string | undefined>[],
  initialStack: StateStack,
  options: TokenizeWithThemeOptions,
): { tokens: ThemedToken[][][], stack: StateStack } {
  const {
    tokenizeMaxLineLength = 0,
    tokenizeTimeLimit = 500,
  } = options
  const colors = themes.map((theme, i) => resolveColors(grammar.colorMapOf(theme), colorReplacements[i]))
  const result: ThemedToken[][][] = themes.map(() => [])
  let stack = initialStack
  for (const [line, lineOffset] of splitLines(code)) {
    if (line === '') {
      result.forEach(r => r.push([]))
      continue
    }
    if (tokenizeMaxLineLength > 0 && line.length >= tokenizeMaxLineLength) {
      result.forEach(r => r.push([
        {
          content: line,
          offset: lineOffset,
          color: '',
          fontStyle: 0,
        },
      ]))
      continue
    }
    const { tokens, ruleStack } = grammar.tokenizeLine2(line, stack, tokenizeTimeLimit)
    result[0].push(binaryToThemedTokens(line, lineOffset, tokens, colors[0]))
    for (let i = 1; i < themes.length; i++)
      result[i].push(binaryToThemedTokens(line, lineOffset, grammar.rethemeLastLine(themes[i]), colors[i]))
    stack = ruleStack
  }
  return { tokens: result, stack }
}
