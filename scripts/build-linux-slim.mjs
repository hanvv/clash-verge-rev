/**
 * Builds the Linux .deb with the debug information split out of its binaries.
 *
 * The release profile keeps `debug = 1` so crash reports stay readable (see Cargo.toml), but on
 * Linux the DWARF stays inside the shipped ELF and makes up most of the package. This runs the
 * regular build, then rewrites the .deb with that debug data moved into a sibling
 * `<package>.debug.tar.xz`. Build IDs and `.gnu_debuglink` tie the two together, so addr2line and
 * gdb still resolve frames while the package only carries code. The build tree keeps its
 * unstripped binaries.
 *
 * Needs binutils, dpkg-deb and xz, and works for any target the host binutils understands.
 *
 * Usage:
 *   pnpm build:linux:slim                     # build, then rewrite the native package
 *   node scripts/build-linux-slim.mjs --no-build --target <triple>
 *                                             # rewrite an existing package (CI)
 */

import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'

import { log_info, log_success } from './utils.mjs'

const root = path.resolve(import.meta.dirname, '..')
const mib = (bytes) => `${(bytes / 1024 / 1024).toFixed(1)} MiB`

const argv = process.argv.slice(2)
const optionValue = (name) =>
  argv.includes(name) ? argv[argv.indexOf(name) + 1] : undefined
const target = optionValue('--target')
const skipBuild = argv.includes('--no-build')

const run = (command, args, options = {}) =>
  execFileSync(command, args, { encoding: 'utf8', ...options })

const walk = (directory) =>
  fs.readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
    const file = path.join(directory, entry.name)
    return entry.isDirectory() ? walk(file) : [file]
  })

const isElf = (file) => {
  const descriptor = fs.openSync(file, 'r')
  const magic = Buffer.alloc(4)
  try {
    fs.readSync(descriptor, magic, 0, magic.length, 0)
  } finally {
    fs.closeSync(descriptor)
  }
  return magic.toString('latin1') === '\x7fELF'
}

function splitDebugInfo(binary, symbols, tools) {
  if (!run(tools.readelf, ['-S', binary]).includes('.debug_info'))
    return undefined

  const before = fs.statSync(binary).size
  const name = path.basename(binary)
  // --only-keep-debug keeps the symbol table with the DWARF, so the stripped file needs neither.
  run(tools.objcopy, [
    '--only-keep-debug',
    binary,
    path.join(symbols, `${name}.debug`),
  ])
  run(tools.strip, ['--strip-debug', '--strip-unneeded', binary])
  run(tools.objcopy, [`--add-gnu-debuglink=${name}.debug`, binary], {
    cwd: symbols,
  })

  return { name, before, after: fs.statSync(binary).size }
}

// dpkg verifies payloads against md5sums and shows Installed-Size, so both follow the new files.
function refreshControl(tree) {
  const payload = path.join(tree, 'usr')
  const files = walk(payload)
  const sums = files.map(
    (file) =>
      `${createHash('md5').update(fs.readFileSync(file)).digest('hex')}  ${path.relative(tree, file)}`,
  )
  fs.writeFileSync(path.join(tree, 'DEBIAN', 'md5sums'), `${sums.join('\n')}\n`)

  const bytes = files.reduce((total, file) => total + fs.statSync(file).size, 0)
  const control = path.join(tree, 'DEBIAN', 'control')
  const text = fs
    .readFileSync(control, 'utf8')
    .replace(
      /^Installed-Size: .*$/m,
      `Installed-Size: ${Math.ceil(bytes / 1024)}`,
    )
  fs.writeFileSync(control, text)
}

function main() {
  if (process.platform !== 'linux')
    throw new Error('build:linux:slim only runs on Linux')

  const { version } = JSON.parse(
    fs.readFileSync(path.join(root, 'package.json'), 'utf8'),
  )
  const bundleDir = path.join(
    target
      ? path.join(root, 'target', target, 'release')
      : path.join(root, 'target', 'release'),
    'bundle',
    'deb',
  )

  if (!skipBuild) {
    const args = ['build', '--bundles', 'deb']
    if (target) args.push('--target', target)
    execFileSync(path.join(root, 'node_modules', '.bin', 'tauri'), args, {
      cwd: root,
      stdio: 'inherit',
    })
  }

  if (!fs.existsSync(bundleDir))
    throw new Error(`no package directory at ${bundleDir}; build it first`)

  const built = fs
    .readdirSync(bundleDir)
    .find((name) => name.endsWith('.deb') && name.includes(`_${version}_`))
  if (!built) throw new Error(`no ${version} package found in ${bundleDir}`)
  const deb = path.join(bundleDir, built)
  const sizeBefore = fs.statSync(deb).size
  const arch = built.match(/_([^_]+)\.deb$/)[1]

  const work = fs.mkdtempSync(path.join(os.tmpdir(), 'clash-verge-slim-'))
  try {
    const tree = path.join(work, 'package')
    const symbols = path.join(work, 'symbols')
    const tools = { objcopy: 'objcopy', readelf: 'readelf', strip: 'strip' }
    fs.mkdirSync(symbols)
    run('dpkg-deb', ['-R', deb, tree])

    const slimmed = walk(path.join(tree, 'usr'))
      .filter(isElf)
      .map((binary) => splitDebugInfo(binary, symbols, tools))
      .filter(Boolean)
    if (slimmed.length === 0)
      throw new Error('no binary in the package carries debug information')
    refreshControl(tree)

    const slim = path.join(work, 'package.deb')
    run('dpkg-deb', ['--build', '--root-owner-group', '-Zxz', tree, slim])
    fs.copyFileSync(slim, deb)

    const archive = path.join(
      bundleDir,
      `Clash.Verge_${version}_${arch}.debug.tar.xz`,
    )
    run('tar', ['-cJf', archive, '-C', symbols, '.'])

    for (const { name, before, after } of slimmed)
      log_info(`${name}: ${mib(before)} -> ${mib(after)}`)
    log_success(`${built}: ${mib(sizeBefore)} -> ${mib(fs.statSync(deb).size)}`)
    log_success(`${path.basename(archive)}: ${mib(fs.statSync(archive).size)}`)
  } finally {
    fs.rmSync(work, { recursive: true, force: true })
  }
}

try {
  main()
} catch (error) {
  console.error(error.message)
  process.exitCode = 1
}
