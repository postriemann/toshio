// Pack what a release publishes: `toshio`, and a package per platform with its native addon,
// which `toshio` installs as an optional dependency, like esbuild's.
//
//   node scripts/pack-release.mjs <addons dir> <out dir> [--allow-missing]
//
// The addons dir has the addons built for each platform (`toshio.<platform>-<arch>.node`).
// With --allow-missing, platforms without one are left out, to try it locally.
import { execFileSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'

export const platforms = [
  {
    name: 'toshio-darwin-arm64',
    addon: 'toshio.darwin-arm64.node',
    os: 'darwin',
    cpu: 'arm64',
    description: 'macOS arm64',
  },
  {
    name: 'toshio-darwin-x64',
    addon: 'toshio.darwin-x64.node',
    os: 'darwin',
    cpu: 'x64',
    description: 'macOS x64',
  },
  {
    name: 'toshio-linux-x64-gnu',
    addon: 'toshio.linux-x64.node',
    os: 'linux',
    cpu: 'x64',
    libc: 'glibc',
    description: 'Linux x64 (glibc)',
  },
  {
    name: 'toshio-linux-arm64-gnu',
    addon: 'toshio.linux-arm64.node',
    os: 'linux',
    cpu: 'arm64',
    libc: 'glibc',
    description: 'Linux arm64 (glibc)',
  },
]

const root = fileURLToPath(new URL('..', import.meta.url))

function run() {
  const args = process.argv.slice(2)
  const allowMissing = args.includes('--allow-missing')
  const [addons, out] = args.filter(arg => !arg.startsWith('--')).map(arg => path.resolve(arg))
  if (!addons || !out)
    throw new Error('Usage: node scripts/pack-release.mjs <addons dir> <out dir> [--allow-missing]')

  const manifestPath = path.join(root, 'packages/toshio/package.json')
  const manifestSource = fs.readFileSync(manifestPath, 'utf-8')
  const manifest = JSON.parse(manifestSource)
  const { version } = manifest

  fs.rmSync(out, { recursive: true, force: true })
  fs.mkdirSync(out, { recursive: true })

  for (const platform of platforms) {
    const addon = path.join(addons, platform.addon)
    if (!fs.existsSync(addon)) {
      if (allowMissing) {
        console.log(`No ${platform.addon}, leaving out ${platform.name}`)
        continue
      }
      throw new Error(`Missing ${addon}`)
    }

    const dir = path.join(out, platform.name)
    fs.mkdirSync(dir)
    fs.copyFileSync(addon, path.join(dir, platform.addon))
    fs.copyFileSync(path.join(root, 'LICENSE'), path.join(dir, 'LICENSE'))
    // The addon is a port of vscode-textmate, with Oniguruma
    fs.copyFileSync(path.join(root, 'packages/core/node_modules/@shikijs/vscode-textmate/LICENSE.md'), path.join(dir, 'LICENSE.vscode-textmate'))
    fs.copyFileSync(path.join(root, 'crates/toshio-core/oniguruma/COPYING'), path.join(dir, 'COPYING.oniguruma'))
    fs.writeFileSync(path.join(dir, 'README.md'), `# ${platform.name}\n\nThe ${platform.description} native addon of [toshio](https://github.com/postriemann/toshio), which installs it.\n`)
    fs.writeFileSync(path.join(dir, 'package.json'), `${JSON.stringify({
      name: platform.name,
      version,
      description: `The ${platform.description} native addon of toshio`,
      author: manifest.author,
      license: 'MIT AND BSD-2-Clause',
      homepage: manifest.homepage,
      repository: { type: 'git', url: manifest.repository.url },
      os: [platform.os],
      cpu: [platform.cpu],
      ...platform.libc
        ? {
            libc: [platform.libc],
          }
        : {},
      main: platform.addon,
      files: [platform.addon, 'LICENSE.vscode-textmate', 'COPYING.oniguruma'],
      engines: manifest.engines,
      publishConfig: manifest.publishConfig,
    }, null, 2)}\n`)
    execFileSync('npm', ['pack', '--pack-destination', out], { cwd: dir, stdio: 'inherit' })
  }

  // Every platform, also those left out: on any other, npm skips them
  manifest.optionalDependencies = Object.fromEntries(platforms.map(platform => [platform.name, version]))
  // What it builds from is bundled in
  delete manifest.devDependencies
  delete manifest.scripts
  fs.writeFileSync(manifestPath, `${JSON.stringify(manifest, null, 2)}\n`)
  const notices = [
    [
      path.join(root, 'LICENSE'),
      path.join(root, 'packages/toshio/LICENSE'),
    ],
    [
      path.join(root, 'packages/shiki/NOTICE'),
      path.join(root, 'packages/toshio/NOTICE'),
    ],
  ]
  for (const [from, to] of notices)
    fs.copyFileSync(from, to)
  try {
    // pnpm's pack replaces `workspace:` and `catalog:` versions with the versions they are
    execFileSync('pnpm', ['pack', '--pack-destination', out], {
      cwd: path.dirname(manifestPath),
      stdio: 'inherit',
    })
  }
  finally {
    fs.writeFileSync(manifestPath, manifestSource)
    for (const [, to] of notices)
      fs.rmSync(to)
  }
}

if (process.argv[1] === fileURLToPath(import.meta.url))
  run()
