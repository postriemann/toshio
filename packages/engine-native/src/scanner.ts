import type { PatternScanner, RegexEngineString } from '@shikijs/types'
import type { IOnigMatch } from '@shikijs/vscode-textmate'
import type { NativeBinding, NativeScanner, NativeString } from './binding'
import { ShikiError } from '@shikijs/types'

export class NativeEngineString implements RegexEngineString {
  readonly _native: NativeString

  constructor(binding: NativeBinding, public readonly content: string) {
    this._native = new binding.NativeString(content)
  }
}

export class NativeEngineScanner implements PatternScanner {
  private readonly _native: NativeScanner

  constructor(private readonly _binding: NativeBinding, patterns: (string | RegExp)[]) {
    try {
      this._native = new _binding.NativeScanner(patterns.map(p => typeof p === 'string'
        ? p
        : p.source))
    }
    catch (e) {
      throw new ShikiError(e instanceof Error
        ? e.message
        : String(e))
    }
  }

  findNextMatchSync(string: string | RegexEngineString, startPosition: number, options?: number | boolean): IOnigMatch | null {
    const native = typeof string === 'string'
      ? new this._binding.NativeString(string)
      : (string as Partial<NativeEngineString>)._native ?? new this._binding.NativeString(string.content)
    return this._native.findNextMatch(native, startPosition, typeof options === 'number'
      ? options
      : 0)
  }

  dispose(): void {}
}
