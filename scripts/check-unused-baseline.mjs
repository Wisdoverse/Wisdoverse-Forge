#!/usr/bin/env node
// Unused-code baseline check (#1403).
//
// knip has no built-in baseline, so this script runs knip with the JSON
// reporter, reduces each finding to one stable line ("<type> <file> <name>",
// no line numbers) and compares it with the checked-in `knip-baseline.json`.
// It fails only on findings that are not in the baseline. Not wired into CI
// yet; a later PR makes it blocking.
//
//   npm run unused:check                                 # compare with baseline
//   node scripts/check-unused-baseline.mjs --write       # rewrite the baseline
//
// Rewrite the baseline in the same PR that removes or adds unused code, so the
// diff of knip-baseline.json shows exactly what changed.

import { execFileSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const BASELINE = 'knip-baseline.json'

// knip JSON report -> sorted, de-duplicated finding lines.
export function findingsFromReport(report) {
  const findings = new Set()
  for (const issue of report.issues ?? []) {
    for (const [type, items] of Object.entries(issue)) {
      if (type === 'file' || type === 'owners' || !Array.isArray(items)) continue
      for (const item of items) {
        // `duplicates` items are arrays of the names exported twice.
        const name = Array.isArray(item) ? item.map((entry) => entry.name).join('|') : item.name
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

export function runUnusedCheck({
  argv = process.argv.slice(2),
  report = runKnip(),
  baselineFile = path.join(repoRoot, BASELINE),
  stdout = process.stdout,
  stderr = process.stderr,
} = {}) {
  const current = findingsFromReport(report)
  if (argv.includes('--write')) {
    fs.writeFileSync(baselineFile, `${JSON.stringify(current, null, 2)}\n`)
    stdout.write(`[unused] Wrote ${current.length} findings to ${BASELINE}.\n`)
    return 0
  }
  if (!fs.existsSync(baselineFile)) {
    stderr.write(`[unused] FAIL: ${BASELINE} is missing. Run with --write to create it.\n`)
    return 1
  }
  const baseline = JSON.parse(fs.readFileSync(baselineFile, 'utf8'))
  const { added, removed } = compareFindings(current, baseline)
  if (removed.length > 0) {
    stdout.write(
      `[unused] ${removed.length} baseline findings are gone. ` +
        'Run `node scripts/check-unused-baseline.mjs --write` to shrink the baseline.\n'
    )
  }
  if (added.length === 0) {
    stdout.write(`[unused] OK: no new findings (${current.length} known in ${BASELINE}).\n`)
    return 0
  }
  stderr.write(`[unused] FAIL: ${added.length} new findings not in ${BASELINE}:\n`)
  for (const finding of added) stderr.write(`- ${finding}\n`)
  stderr.write(
    'Remove the unused code, or if it is used in a way knip cannot see, adjust knip.json.\n'
  )
  return 1
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  process.exit(runUnusedCheck())
}
