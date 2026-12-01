#!/usr/bin/env node
import { spawnSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { relative, resolve, sep } from 'node:path'
import { URL, fileURLToPath } from 'node:url'

const root = fileURLToPath(new URL('../', import.meta.url))
const baseline = new URL('../rust/unused-dependencies-baseline.tsv', import.meta.url)
const version = '0.10.1'

function run(args, allowedStatuses) {
  const result = spawnSync('cargo-machete', args, { cwd: root, encoding: 'utf8' })
  if (result.error) throw result.error
  // Machete can emit findings and still report a partial scan on stderr.
  if (!allowedStatuses.includes(result.status) || result.stderr.trim()) {
    throw new Error(
      `cargo-machete failed (${result.signal ?? result.status})\n${result.stderr || result.stdout}`
    )
  }
  return result
}

try {
  const args = process.argv.slice(2)
  const snapshot = args.length === 1 && args[0] === '--snapshot'
  if (args.length && !snapshot)
    throw new Error('Usage: node scripts/report-rust-unused-deps.mjs [--snapshot]')

  const installed = run(['--version'], [0]).stdout.trim()
  if (installed !== version) throw new Error(`Install cargo-machete ${version}; found ${installed}`)

  const scan = run(
    ['--json', '--with-metadata', '--skip-target-dir', '--skip', './rust/third_party', 'rust'],
    [0, 1]
  )
  const { crates } = JSON.parse(scan.stdout)
  const findings = new Set(
    crates.flatMap(({ manifest_path, package_name, unused }) => {
      const manifest = relative(root, resolve(root, manifest_path)).split(sep).join('/')
      return unused.map((dependency) => [manifest, package_name, dependency].join('\t'))
    })
  )
  if (scan.status !== Number(findings.size > 0))
    throw new Error('Scan output does not match the exit status')

  const rows = [...findings].sort()
  if (snapshot) {
    for (const row of rows) console.log(row)
  } else {
    const known = new Set(readFileSync(baseline, 'utf8').trim().split(/\r?\n/).filter(Boolean))
    for (const row of rows) if (!known.has(row)) console.log(`added\t${row}`)
    for (const row of known) if (!findings.has(row)) console.log(`removed\t${row}`)
    console.log(`cargo-machete ${version}: ${rows.length} reported, ${known.size} in baseline`)
  }
} catch (error) {
  console.error(error.message)
  process.exitCode = 2
}
