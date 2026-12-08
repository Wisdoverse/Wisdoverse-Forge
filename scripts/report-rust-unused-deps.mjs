#!/usr/bin/env node
import { spawnSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { relative, resolve, sep } from 'node:path'
import { URL, fileURLToPath, pathToFileURL } from 'node:url'

const root = fileURLToPath(new URL('../', import.meta.url))
const baseline = new URL('../rust/unused-dependencies-baseline.tsv', import.meta.url)
const version = '0.10.1'

function run(args) {
  return spawnSync('cargo-machete', args, { cwd: root, encoding: 'utf8' })
}

function checked(result, allowedStatuses) {
  if (result.error) throw result.error
  // Machete can emit findings and still report a partial scan on stderr.
  if (!allowedStatuses.includes(result.status) || result.stderr.trim()) {
    throw new Error(
      `cargo-machete failed (${result.signal ?? result.status})\n${result.stderr || result.stdout}`
    )
  }
  return result
}

export function findingsFromScan(scan) {
  checked(scan, [0, 1])
  const output = JSON.parse(scan.stdout)
  if (!output || typeof output !== 'object' || Array.isArray(output)) {
    throw new Error('Unrecognized cargo-machete JSON output')
  }
  // cargo-machete 0.10.1 omits the crates field when the scan has no findings.
  const keys = Object.keys(output)
  const crates = keys.length === 0 ? [] : output.crates
  if (keys.length > 1 || !Array.isArray(crates)) {
    throw new Error('Unrecognized cargo-machete JSON output')
  }
  const findings = new Set(
    crates.flatMap(({ manifest_path, package_name, unused }) => {
      if (
        typeof manifest_path !== 'string' ||
        typeof package_name !== 'string' ||
        !Array.isArray(unused) ||
        !unused.every((dependency) => typeof dependency === 'string')
      ) {
        throw new Error('Unrecognized cargo-machete crate record')
      }
      const manifest = relative(root, resolve(root, manifest_path)).split(sep).join('/')
      return unused.map((dependency) => [manifest, package_name, dependency].join('\t'))
    })
  )
  if (scan.status !== Number(findings.size > 0))
    throw new Error('Scan output does not match the exit status')

  return findings
}

function main() {
  const args = process.argv.slice(2)
  const snapshot = args.length === 1 && args[0] === '--snapshot'
  const check = args.length === 1 && args[0] === '--check'
  if (args.length && !snapshot && !check)
    throw new Error('Usage: node scripts/report-rust-unused-deps.mjs [--snapshot|--check]')

  const installed = checked(run(['--version']), [0]).stdout.trim()
  if (installed !== version) throw new Error(`Install cargo-machete ${version}; found ${installed}`)

  const findings = findingsFromScan(
    run(['--json', '--with-metadata', '--skip-target-dir', '--skip', './rust/third_party', 'rust'])
  )

  const rows = [...findings].sort()
  if (snapshot) {
    for (const row of rows) console.log(row)
  } else {
    const known = new Set(readFileSync(baseline, 'utf8').trim().split(/\r?\n/).filter(Boolean))
    for (const row of rows) {
      if (!known.has(row)) console.log(`added\t${row}`)
      else if (check) console.log(`known\t${row}`)
    }
    for (const row of known) if (!findings.has(row)) console.log(`removed\t${row}`)
    console.log(`cargo-machete ${version}: ${rows.length} reported, ${known.size} in baseline`)
    if (check && rows.some((row) => !known.has(row))) {
      console.error(
        'New unused Rust dependencies found. Remove them or update the baseline in a reviewed PR.'
      )
      process.exitCode = 1
    }
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    main()
  } catch (error) {
    console.error(error.message)
    process.exitCode = 2
  }
}
