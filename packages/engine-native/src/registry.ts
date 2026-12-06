import type {
  IGrammarConfiguration,
  IRawGrammar,
  IRawTheme,
  IToken,
  ITokenizeLineResult,
  ITokenizeLineResult2,
  StateStack,
} from '@shikijs/vscode-textmate'
import type { NativeBinding, NativeRegistry, NativeStateStack } from './binding'
import { ShikiError } from '@shikijs/types'
import { INITIAL } from '@shikijs/vscode-textmate'

function stringifyGrammar(grammar: IRawGrammar): string {
  // Precompiled grammars hold `RegExp`s; the native engine takes their source like the WASM one
  return JSON.stringify(grammar, (_, value) => value instanceof RegExp
    ? value.source
    : value)
}

function rethrow(e: unknown): never {
  if (e instanceof ShikiError)
    throw e
  throw new ShikiError(e instanceof Error
    ? e.message
    : String(e))
}

/**
 * A `Map` that remembers which keys were set since the last `takeDirty()`.
 */
class DirtyMap<V> extends Map<string, V> {
  dirty: Set<string> | undefined

  override set(key: string, value: V): this {
    (this.dirty ??= new Set()).add(key)
    return super.set(key, value)
  }
}

/**
 * Raw tokens of one or more themes for a whole code string.
 *
 * Per line: `line start, line length, token count`, then `start, metadata` per token.
 * A token count of `LONG_LINE` marks a line left untokenized.
 */
export interface NativeCodeTokens {
  lines: Uint32Array[]
  colorMaps: string[][]
  stack: StateStack
}

export const LONG_LINE = 0xFFFFFFFF

export interface NativeHtmlOptions {
  maxLineLength: number
  timeLimit: number
  /** Render for `themes` (with CSS variables) rather than `theme` */
  multiple: boolean
  /** With `themes`: the first theme is the default color, without a variable */
  defaultColor: boolean
  cssVariablePrefix: string
  mergeWhitespaces: boolean
}

/**
 * vscode-textmate's `INITIAL` (`StateStackImpl.NULL`): no parent and no scopes.
 */
function isInitial(state: StateStack): boolean {
  const s = state as unknown as { parent?: unknown, nameScopesList?: unknown }
  return s.parent === null && s.nameScopesList === null
}

/**
 * Drop-in for vscode-textmate's `SyncRegistry` that tokenizes in Rust.
 *
 * vscode-textmate's `Registry` keeps loading grammars and their dependencies into
 * `_rawGrammars`; grammars created here compile and tokenize them natively.
 */
export class NativeSyncRegistry {
  readonly _grammars = new Map<string, NativeGrammar>()
  readonly _rawGrammars = new DirtyMap<IRawGrammar>()
  readonly _injectionGrammars = new Map<string, string[]>()
  readonly _native: NativeRegistry
  readonly _binding: NativeBinding
  _themeId = -1

  private readonly _sent = new Map<string, IRawGrammar>()
  private readonly _themeIds = new WeakMap<IRawTheme, number>()
  private readonly _colorMaps = new Map<number, string[]>()
  private _nextConfiguration: IGrammarConfiguration | undefined

  constructor(binding: NativeBinding) {
    this._binding = binding
    this._native = new binding.NativeRegistry()
  }

  dispose(): void {
    for (const grammar of this._grammars.values())
      grammar.dispose()
  }

  /**
   * vscode-textmate passes compiled bracket selectors; the native grammar needs their source.
   */
  setNextConfiguration(configuration: IGrammarConfiguration | undefined): void {
    this._nextConfiguration = configuration
  }

  themeId(theme: IRawTheme): number {
    let id = this._themeIds.get(theme)
    if (id === undefined) {
      id = this._native.addTheme(JSON.stringify({ settings: theme.settings }))
      this._themeIds.set(theme, id)
    }
    return id
  }

  setRawTheme(theme: IRawTheme): void {
    this._themeId = this.themeId(theme)
  }

  setTheme(): void {
    throw new ShikiError('Native registries take raw themes, use `setRawTheme()`')
  }

  /**
   * The theme's color map, with a hole at index 0 like vscode-textmate's. Shared; don't mutate.
   */
  colorMapOf(themeId: number): string[] {
    let colorMap = this._colorMaps.get(themeId)
    if (!colorMap) {
      colorMap = this._native.colorMap(themeId)
      delete colorMap[0]
      this._colorMaps.set(themeId, colorMap)
    }
    return colorMap
  }

  getColorMap(): string[] {
    return this.colorMapOf(this._themeId).slice()
  }

  addGrammar(grammar: IRawGrammar, injectionScopeNames?: string[]): void {
    this._rawGrammars.set(grammar.scopeName, grammar)
    if (injectionScopeNames)
      this._injectionGrammars.set(grammar.scopeName, injectionScopeNames)
  }

  lookup(scopeName: string): IRawGrammar | undefined {
    return this._rawGrammars.get(scopeName)
  }

  injections(targetScope: string): string[] {
    return this._injectionGrammars.get(targetScope)!
  }

  /**
   * Send raw grammars added or replaced since the last sync to the native registry.
   */
  _sync(): void {
    const dirty = this._rawGrammars.dirty
    if (!dirty)
      return
    this._rawGrammars.dirty = undefined
    for (const scopeName of dirty) {
      const raw = this._rawGrammars.get(scopeName)
      if (!raw || this._sent.get(scopeName) === raw)
        continue
      this._native.setGrammar(stringifyGrammar(raw))
      this._sent.set(scopeName, raw)
    }
  }

  grammarForScopeName(
    scopeName: string,
    initialLanguage: number,
    _embeddedLanguages: unknown,
    _tokenTypes: unknown,
    balancedBracketSelectors: unknown,
  ): NativeGrammar | null {
    if (!this._grammars.has(scopeName)) {
      if (!this._rawGrammars.get(scopeName))
        return null
      this._sync()
      const configuration = this._nextConfiguration
      const id = this._native.createGrammar(
        scopeName,
        this._injectionGrammars.get(scopeName) || [],
        balancedBracketSelectors
          ? configuration?.balancedBracketSelectors || []
          : null,
        balancedBracketSelectors
          ? configuration?.unbalancedBracketSelectors || []
          : null,
        initialLanguage,
      )
      if (id === null)
        return null
      this._grammars.set(scopeName, new NativeGrammar(this, id))
    }
    return this._grammars.get(scopeName)!
  }
}

/**
 * A grammar tokenized in Rust, with vscode-textmate's `IGrammar` interface.
 */
export class NativeGrammar {
  /** Set by Shiki to the language name */
  name?: string

  constructor(
    private readonly _registry: NativeSyncRegistry,
    private readonly _id: number,
  ) {}

  private _stack(state: StateStack | null | undefined): NativeStateStack | null {
    if (!state || state === INITIAL)
      return null
    if (state instanceof (this._registry._binding.NativeStateStack as any))
      return state as unknown as NativeStateStack
    // `INITIAL` of another copy of vscode-textmate, as when bundled
    if (isInitial(state))
      return null
    throw new ShikiError('Invalid grammar state: it was not created by the native engine')
  }

  private _lastStack(fallback: StateStack | null | undefined): StateStack {
    return (this._registry._native.lastStack() as unknown as StateStack | null) ?? fallback ?? INITIAL
  }

  tokenizeLine(lineText: string, prevState: StateStack | null, timeLimit = 0): ITokenizeLineResult {
    const native = this._registry._native
    this._registry._sync()
    let tokens: IToken[]
    try {
      tokens = native.tokenizeLine(this._id, lineText, this._stack(prevState), timeLimit)
    }
    catch (e) {
      rethrow(e)
    }
    return {
      tokens,
      ruleStack: this._lastStack(prevState),
      stoppedEarly: native.lastStoppedEarly(),
    }
  }

  tokenizeLine2(lineText: string, prevState: StateStack | null, timeLimit = 0): ITokenizeLineResult2 {
    const native = this._registry._native
    this._registry._sync()
    let tokens: Uint32Array
    try {
      tokens = native.tokenizeLine2(this._id, this._registry._themeId, lineText, this._stack(prevState), timeLimit)
    }
    catch (e) {
      rethrow(e)
    }
    return {
      tokens,
      ruleStack: this._lastStack(prevState),
      stoppedEarly: native.lastStoppedEarly(),
    }
  }

  /**
   * Tokenize every line of `code` for each theme in one call.
   */
  tokenizeCode(
    code: string,
    themes: IRawTheme[],
    prevState: StateStack | null | undefined,
    maxLineLength: number,
    timeLimit: number,
  ): NativeCodeTokens {
    const registry = this._registry
    registry._sync()
    const ids = themes.map(t => registry.themeId(t))
    let lines: Uint32Array[]
    try {
      lines = registry._native.tokenizeCode(this._id, ids, code, this._stack(prevState), maxLineLength, timeLimit)
    }
    catch (e) {
      rethrow(e)
    }
    return {
      lines,
      colorMaps: ids.map(id => registry.colorMapOf(id)),
      stack: this._lastStack(prevState),
    }
  }

  /**
   * The lines of `codeToHtml` (the content of `<code>`), rendered natively; `null` when
   * the code can't be (it has lone surrogates).
   */
  renderHtml(
    code: string,
    themes: IRawTheme[],
    colors: string[][],
    variants: string[],
    prevState: StateStack | null | undefined,
    options: NativeHtmlOptions,
  ): string | null {
    const registry = this._registry
    registry._sync()
    const ids = themes.map(t => registry.themeId(t))
    try {
      return registry._native.renderHtml(
        this._id,
        ids,
        colors,
        variants,
        code,
        this._stack(prevState),
        options.maxLineLength,
        options.timeLimit,
        options.multiple,
        options.defaultColor,
        options.cssVariablePrefix,
        options.mergeWhitespaces,
      )
    }
    catch (e) {
      rethrow(e)
    }
  }

  /**
   * Binary tokens (as `tokenizeLine2` returns) of the last line tokenized, with the
   * attributes of another theme. Saves scanning the line again.
   */
  rethemeLastLine(theme: IRawTheme): Uint32Array {
    const registry = this._registry
    try {
      return registry._native.rethemeLastLine(this._id, registry.themeId(theme))
    }
    catch (e) {
      rethrow(e)
    }
  }

  colorMapOf(theme: IRawTheme): string[] {
    return this._registry.colorMapOf(this._registry.themeId(theme))
  }

  /**
   * The state after scanning `code`, without producing tokens.
   */
  stateAfter(code: string, prevState: StateStack | null | undefined, maxLineLength: number, timeLimit: number): StateStack {
    const registry = this._registry
    registry._sync()
    try {
      registry._native.stateAfter(this._id, code, this._stack(prevState), maxLineLength, timeLimit)
    }
    catch (e) {
      rethrow(e)
    }
    return this._lastStack(prevState)
  }

  dispose(): void {
    this._registry._native.disposeGrammar(this._id)
  }
}
