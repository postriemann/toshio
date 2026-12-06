import { defineConfig } from 'tsdown'
import pkg from './package.json' with { type: 'json' }

export default defineConfig({
  entry: [
    'src/index.ts',
    'src/browser.ts',
  ],
  dts: {
    compilerOptions: {
      paths: {},
    },
  },
  external: [
    ...Object.keys(pkg.dependencies),
  ],
})
