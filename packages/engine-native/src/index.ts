import type { RegexEngine } from '@shikijs/types'
import process from 'node:process'
import { ShikiError } from '@shikijs/types'
import { getLoadError, loadBinding } from './binding'
import { NativeSyncRegistry } from './registry'
import { NativeEngineScanner, NativeEngineString } from './scanner'

export type { NativeCodeTokens, NativeHtmlOptions } from './registry'
export { LONG_LINE, NativeGrammar, NativeSyncRegistry } from './registry'

/**
 * Whether the native addon is available for this platform.
 */
export function isNativeEngineAvailable(): boolean {
  return loadBinding() !== null
}

/**
 * Create an engine that tokenizes in Rust, with Oniguruma compiled natively.
 *
 * It matches the same way as `createOnigurumaEngine()` (same Oniguruma version and
 * options), so the output is identical, but grammars are run entirely in native code.
 * Only available in Node.js on platforms the addon is built for.
 */
export function createNativeEngine(): RegexEngine {
  const binding = loadBinding()
  if (!binding) {
    const cause = getLoadError()
    throw new ShikiError(`The native engine is not available on ${process.platform}-${process.arch}: ${cause instanceof Error
      ? cause.message
      : cause}`)
  }
  return {
    createScanner(patterns) {
      return new NativeEngineScanner(binding, patterns)
    },
    createString(s) {
      return new NativeEngineString(binding, s)
    },
    createSyncRegistry() {
      return new NativeSyncRegistry(binding)
    },
  }
}
