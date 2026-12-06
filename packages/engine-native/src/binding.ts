import { createRequire } from 'node:module'
import process from 'node:process'

export interface NativeToken {
  startIndex: number
  endIndex: number
  scopes: string[]
}

export interface NativeCaptureIndex {
  start: number
  end: number
  length: number
}

export interface NativeMatch {
  index: number
  captureIndices: NativeCaptureIndex[]
}

export interface NativeStateStack {
  readonly depth: number
  equals: (other: NativeStateStack) => boolean
  getScopes: () => string[]
  clone: () => NativeStateStack
}

export interface NativeRegistry {
  setGrammar: (json: string) => string
  hasGrammar: (scopeName: string) => boolean
  createGrammar: (
    scopeName: string,
    injections: string[],
    balancedBracketSelectors: string[] | null,
    unbalancedBracketSelectors: string[] | null,
    initialLanguage: number,
  ) => number | null
  disposeGrammar: (grammar: number) => void
  addTheme: (json: string) => number
  disposeTheme: (theme: number) => void
  colorMap: (theme: number) => string[]
  tokenizeLine: (grammar: number, line: string, prev: NativeStateStack | null, timeLimit: number) => NativeToken[]
  tokenizeLine2: (grammar: number, theme: number, line: string, prev: NativeStateStack | null, timeLimit: number) => Uint32Array
  tokenizeCode: (grammar: number, themes: number[], code: string, prev: NativeStateStack | null, maxLineLength: number, timeLimit: number) => Uint32Array[]
  stateAfter: (grammar: number, code: string, prev: NativeStateStack | null, maxLineLength: number, timeLimit: number) => void
  renderHtml: (
    grammar: number,
    themes: number[],
    colors: string[][],
    variants: string[],
    code: string,
    prev: NativeStateStack | null,
    maxLineLength: number,
    timeLimit: number,
    multiple: boolean,
    defaultColor: boolean,
    cssVariablePrefix: string,
    mergeWhitespaces: boolean,
  ) => string | null
  rethemeLastLine: (grammar: number, theme: number) => Uint32Array
  lastStack: () => NativeStateStack | null
  lastStoppedEarly: () => boolean
}

export interface NativeString {}

export interface NativeScanner {
  findNextMatch: (string: NativeString, startPosition: number, options: number) => NativeMatch | null
}

export interface NativeBinding {
  NativeRegistry: new () => NativeRegistry
  NativeStateStack: { prototype: NativeStateStack }
  NativeString: new (content: string) => NativeString
  NativeScanner: new (patterns: string[]) => NativeScanner
}

let binding: NativeBinding | null | undefined
let loadError: unknown

/**
 * Load the native addon built for this platform, or `null` when there is none.
 */
export function loadBinding(): NativeBinding | null {
  if (binding !== undefined)
    return binding
  try {
    const require = createRequire(import.meta.url)
    binding = require(`../native/toshio.${process.platform}-${process.arch}.node`) as NativeBinding
    // vscode-textmate's `StateStack.clone()`; native states are immutable
    binding.NativeStateStack.prototype.clone = function (this: NativeStateStack) {
      return this
    }
  }
  catch (e) {
    loadError = e
    binding = null
  }
  return binding
}

export function getLoadError(): unknown {
  return loadError
}
