import type { RegexEngine } from '@shikijs/types'
import { ShikiError } from '@shikijs/types'

// The native addon only exists in Node.js

export function isNativeEngineAvailable(): boolean {
  return false
}

export function createNativeEngine(): RegexEngine {
  throw new ShikiError('The native engine is only available in Node.js')
}
