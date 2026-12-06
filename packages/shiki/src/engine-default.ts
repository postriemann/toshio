import type { RegexEngine } from '@shikijs/types'
import { createOnigurumaEngine } from './engine-oniguruma'

/**
 * The native engine in Node.js when its addon is available for the platform,
 * otherwise Oniguruma in WebAssembly. Set `SHIKI_NATIVE=0` to always use WebAssembly.
 */
export async function createDefaultEngine(): Promise<RegexEngine> {
  // Not imported from `node:process`, this also runs in browsers
  // eslint-disable-next-line node/prefer-global/process
  const process = globalThis.process
  if (process?.versions?.node && process.env?.SHIKI_NATIVE !== '0') {
    try {
      const { createNativeEngine, isNativeEngineAvailable } = await import('@shikijs/engine-native')
      if (isNativeEngineAvailable())
        return createNativeEngine()
    }
    catch {}
  }
  return createOnigurumaEngine(import('shiki/wasm'))
}
