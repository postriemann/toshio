// Install the packages from `pack-release.mjs` into a new project, the way users get them,
// and check that `toshio` highlights natively, the same as with WebAssembly.
//
//   node scripts/smoke-test-release.mjs <out dir>
import { execFileSync } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { platforms } from './pack-release.mjs'

const out = path.resolve(process.argv[2] ?? '')
const tarballs = fs.readdirSync(out).filter(file => file.endsWith('.tgz'))
const toshio = tarballs.find(file => /^toshio-\d/.test(file))
const platform = platforms.find(platform => platform.addon === `toshio.${process.platform}-${process.arch}.node`)
const addon = platform && tarballs.find(file => file.startsWith(`${platform.name}-`))
if (!toshio || !addon)
  throw new Error(`No toshio or ${platform?.name ?? 'platform'} tarball in ${out}`)

const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'toshio-smoke-'))
fs.writeFileSync(path.join(dir, 'package.json'), JSON.stringify({ name: 'toshio-smoke', private: true, type: 'module' }))
// The other platforms' packages aren't on npm before their first release: npm skips them
execFileSync('npm', [
  'install',
  '--no-audit',
  '--no-fund',
  path.join(out, toshio),
  path.join(out, addon),
], { cwd: dir, stdio: 'inherit' })

fs.writeFileSync(path.join(dir, 'check.mjs'), `
import assert from 'node:assert/strict'
import { codeToHtml } from 'toshio'
import { createHighlighterCore } from 'toshio/core'
import { createNativeEngine, isNativeEngineAvailable } from 'toshio/engine/native'
import { createOnigurumaEngine } from 'toshio/engine/oniguruma'

assert.ok(isNativeEngineAvailable(), 'the native engine is available')

const code = 'const greeting: string = \`Hello \${name}\`\\nexport default greeting\\n'
const options = { lang: 'typescript', theme: 'vitesse-dark' }
const langs = [import('toshio/langs/typescript.mjs')]
const themes = [import('toshio/themes/vitesse-dark.mjs')]

const native = await createHighlighterCore({ engine: createNativeEngine(), langs, themes })
const wasm = await createHighlighterCore({ engine: createOnigurumaEngine(import('toshio/wasm')), langs, themes })
const html = native.codeToHtml(code, options)
assert.equal(html, wasm.codeToHtml(code, options))
assert.equal(await codeToHtml(code, options), html)
assert.match(html, /<span style="color:#/)
console.log('toshio highlights natively, the same as with WebAssembly')
`)
execFileSync(process.execPath, ['check.mjs'], { cwd: dir, stdio: 'inherit' })
fs.rmSync(dir, { recursive: true, force: true })
