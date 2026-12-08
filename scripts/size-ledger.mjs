#!/usr/bin/env node
// Size ledger (#1403).
//
// Prints the lines of every tracked file (`git ls-files`), grouped by area, as
// a markdown table with totals and percentages. Deletion work measures itself
// against this table: run it before and after, and paste both into the PR.
//
//   node scripts/size-ledger.mjs
//
// Binary files (any NUL byte) and symlinks count as files but not as lines;
// symlinks are not followed, so a link's target is never counted twice.

import { execFileSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')

export const AREAS = [
  'Rust production',
  'Rust tests',
  'src/app and shared production',
  'TypeScript and JS tests',
  'Scripts',
  'SQL migrations',
  'Generated',
  'Lockfiles and vendored',
  'Docs',
  'Other',
]

// First matching rule wins, so the order matters: vendored and generated
// paths are claimed before the language rules can count them as hand-written.
export function classifyPath(file) {
  const base = path.posix.basename(file)
  if (
    base === 'package-lock.json' ||
    base === 'Cargo.lock' ||
    file.startsWith('rust/third_party/')
  ) {
    return 'Lockfiles and vendored'
  }
  if (file.startsWith('shared/generated/')) return 'Generated'
  if (/(^|\/)migrations\/[^/]+\.sql$/.test(file)) return 'SQL migrations'
  if (file.startsWith('rust/') && file.endsWith('.rs')) {
    return /(^|\/)tests\//.test(file) || /_tests?\.rs$/.test(base) || base === 'tests.rs'
      ? 'Rust tests'
      : 'Rust production'
  }
  if (
    file.startsWith('tests/') ||
    /(^|\/)__tests__\//.test(file) ||
    /\.(test|spec)\.(ts|tsx|mjs|js)$/.test(base)
  ) {
    return 'TypeScript and JS tests'
  }
  if (file.startsWith('src/app/') || file.startsWith('shared/')) {
    return 'src/app and shared production'
  }
  if (/(^|\/)scripts\//.test(file)) return 'Scripts'
  if (file.startsWith('docs/') || base.endsWith('.md')) return 'Docs'
  return 'Other'
}

function countLines(buffer) {
  if (buffer.includes(0)) return 0
  let lines = 0
  for (const byte of buffer) if (byte === 10) lines += 1
  return buffer.length > 0 && buffer[buffer.length - 1] !== 10 ? lines + 1 : lines
}

// entries: [{ file, lines }] -> markdown table string.
export function renderLedger(entries, heading) {
  const totals = new Map(AREAS.map((area) => [area, { files: 0, lines: 0 }]))
  for (const { file, lines } of entries) {
    const row = totals.get(classifyPath(file))
    row.files += 1
    row.lines += lines
  }
  const allLines = entries.reduce((sum, entry) => sum + entry.lines, 0)
  const pct = (lines) => (allLines ? ((lines / allLines) * 100).toFixed(1) : '0.0')
  const out = [heading, '', '| Area | Files | Lines | Share |', '|---|---:|---:|---:|']
  for (const [area, { files, lines }] of totals) {
    out.push(`| ${area} | ${files} | ${lines} | ${pct(lines)}% |`)
  }
  out.push(`| **Total** | **${entries.length}** | **${allLines}** | **100.0%** |`)
  return `${out.join('\n')}\n`
}

/** @param {{ cwd?: string, stdout?: { write(chunk: string): unknown } }} [options] */
export function runSizeLedger({ cwd = repoRoot, stdout = process.stdout } = {}) {
  const git = (args) => execFileSync('git', args, { cwd, encoding: 'utf8', maxBuffer: 64 << 20 })
  const files = git(['ls-files', '-z']).split('\0').filter(Boolean)
  const entries = files
    .map((file) => {
      const full = path.join(cwd, file)
      // `git ls-files` also lists deleted-but-unstaged files and submodule dirs; skip them.
      const stat = fs.lstatSync(full, { throwIfNoEntry: false })
      if (stat?.isSymbolicLink()) return { file, lines: 0 }
      return stat?.isFile() ? { file, lines: countLines(fs.readFileSync(full)) } : null
    })
    .filter(Boolean)
  const sha = git(['rev-parse', '--short', 'HEAD']).trim()
  stdout.write(renderLedger(entries, `Size ledger at ${sha} (tracked files, \`git ls-files\`)`))
  return 0
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  process.exit(runSizeLedger())
}
