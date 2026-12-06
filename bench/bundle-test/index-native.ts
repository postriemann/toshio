import { codeToHtml, createShikiPrimitiveAsync } from '@shikijs/core'
import { createNativeEngine } from '@shikijs/engine-native'

const shiki = createShikiPrimitiveAsync(
  {
    langs: [
      import('@shikijs/langs/ts'),
    ],
    themes: [
      import('@shikijs/themes/vitesse-dark'),
    ],
    engine: createNativeEngine(),
  },
)

export async function highlight(code: string): Promise<string> {
  return codeToHtml(await shiki, code, { lang: 'ts', theme: 'vitesse-dark' })
}
