// Build the Rust binding and copy it next to the package as `native/toshio.<platform>-<arch>.node`
import { execFileSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'

const root = fileURLToPath(new URL('../../..', import.meta.url))
const profile = process.env.TOSHIO_PROFILE || 'release'

// Releases build the addon for each platform separately
if (process.env.TOSHIO_SKIP_NATIVE) {
  console.log('Skipped building the native addon (TOSHIO_SKIP_NATIVE)')
  process.exit(0)
}

execFileSync('cargo', [
  'build',
  '-p',
  'toshio-node',
  '--profile',
  profile,
], { cwd: root, stdio: 'inherit' })

const dir = profile === 'dev'
  ? 'debug'
  : profile
const file = {
  darwin: 'libtoshio_node.dylib',
  linux: 'libtoshio_node.so',
  win32: 'toshio_node.dll',
}[process.platform]
if (!file)
  throw new Error(`Unsupported platform: ${process.platform}`)

const out = fileURLToPath(new URL(`../native/toshio.${process.platform}-${process.arch}.node`, import.meta.url))
fs.mkdirSync(path.dirname(out), { recursive: true })
fs.copyFileSync(path.join(root, 'target', dir, file), out)
console.log(`Built ${path.relative(root, out)}`)
