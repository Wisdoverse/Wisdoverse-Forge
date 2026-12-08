#!/usr/bin/env node
// Unused-code baseline check (#1403).
//
// knip has no built-in baseline, so this script runs knip with the JSON
// reporter, reduces each finding to one stable line ("<type> <file> <name>",
// no line numbers) and compares it with the checked-in `knip-baseline.json`.
// It fails on new findings and scanner errors.
//
//   npm run unused:check                                 # compare with baseline
//   npm run unused:check -- --show-all                   # include every finding
//   node scripts/check-unused-baseline.mjs --write       # shrink the baseline
//
// `--write` only shrinks: it keeps the baseline lines knip still reports and
// drops the fixed ones. It never adds a finding, so a regression cannot be
// absorbed by refreshing. To accept a new finding, a person adds its line to
// knip-baseline.json by hand in a reviewed PR.

import { execFileSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const BASELINE = 'knip-baseline.json'

function qualifiedName(item) {
  return item.namespace ? `${item.namespace}.${item.name}` : item.name
}

// knip JSON report -> sorted, de-duplicated finding lines.
export function findingsFromReport(report) {
  if (!Array.isArray(report?.issues)) throw new Error('Unrecognized Knip JSON output')
  const findings = new Set()
  for (const issue of report.issues) {
    for (const [type, items] of Object.entries(issue)) {
      if (type === 'file' || type === 'owners' || !Array.isArray(items)) continue
      for (const item of items) {
        // `duplicates` items are arrays of the names exported twice.
        // Members are sorted so their order cannot change the key.
        const name = Array.isArray(item)
          ? item.map(qualifiedName).sort().join('|')
          : qualifiedName(item)
        findings.add(`${type} ${issue.file} ${name}`)
      }
    }
  }
  return [...findings].sort()
}

export function compareFindings(current, baseline) {
  const known = new Set(baseline)
  const now = new Set(current)
  return {
    added: current.filter((finding) => !known.has(finding)),
    removed: baseline.filter((finding) => !now.has(finding)),
  }
}

function runKnip() {
  const out = execFileSync(
    process.execPath,
    [
      path.join(repoRoot, 'node_modules/knip/bin/knip.js'),
      '--reporter',
      'json',
      '--no-exit-code',
      '--no-progress',
    ],
    { cwd: repoRoot, encoding: 'utf8', maxBuffer: 64 << 20 }
  )
  return JSON.parse(out)
}

/**
 * @param {{ argv?: string[], report?: object, baselineFile?: string, stdout?: { write(chunk: string): unknown }, stderr?: { write(chunk: string): unknown } }} [options]
 *   `report` is knip's JSON report.
 */
export function runUnusedCheck({
  argv = process.argv.slice(2),
  report = runKnip(),
  baselineFile = path.join(repoRoot, BASELINE),
  stdout = process.stdout,
  stderr = process.stderr,
} = {}) {
  const current = findingsFromReport(report)
  if (argv.includes('--show-all')) {
    for (const finding of current) stdout.write(`${finding}\n`)
  }
  if (!fs.existsSync(baselineFile)) {
    stderr.write(`[unused] FAIL: ${BASELINE} is missing. Restore it from git.\n`)
    return 1
  }
  let baseline = JSON.parse(fs.readFileSync(baselineFile, 'utf8'))
  const { added, removed } = compareFindings(current, baseline)
  if (removed.length > 0 && argv.includes('--write')) {
    baseline = baseline.filter((finding) => !removed.includes(finding))
    fs.writeFileSync(baselineFile, `${JSON.stringify(baseline, null, 2)}\n`)
    stdout.write(`[unused] Removed ${removed.length} fixed findings from ${BASELINE}.\n`)
  } else if (removed.length > 0) {
    stdout.write(
      `[unused] ${removed.length} baseline findings are gone. ` +
        'Run `node scripts/check-unused-baseline.mjs --write` to shrink the baseline.\n'
    )
  }
  if (added.length === 0) {
    stdout.write(`[unused] OK: no new findings (${baseline.length} known in ${BASELINE}).\n`)
    return 0
  }
  stderr.write(`[unused] FAIL: ${added.length} new findings not in ${BASELINE}:\n`)
  for (const finding of added) stderr.write(`- ${finding}\n`)
  stderr.write(
    'Remove the unused code, adjust knip.json if knip cannot see a real use, or add the ' +
      'line to the baseline by hand in a reviewed PR. `--write` never adds findings.\n'
  )
  return 1
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  process.exit(runUnusedCheck())
}
