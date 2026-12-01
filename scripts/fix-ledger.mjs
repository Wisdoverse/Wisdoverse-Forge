#!/usr/bin/env node
// Fix ledger: maps every past bug-fix commit to a property-test class.
//
//   node scripts/fix-ledger.mjs          print the ledger as a markdown table
//   node scripts/fix-ledger.mjs --check  validate tests/property/fix-ledger.json
//
// The mapping lives in tests/property/fix-ledger.json. This is a local helper,
// not a CI gate. See CONTRIBUTING.md ("Fix ledger").

import { execFileSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const ledgerPath = path.join(repoRoot, 'tests/property/fix-ledger.json')
const FIX_SUBJECT = /\bfix|bug/i
const REASONS = [
  'docs',
  'ci',
  'build',
  'deps',
  'infra',
  'test-only',
  'ui-copy',
  'revert',
  'not-a-fix',
]

export function isFixSubject(subject) {
  return FIX_SUBJECT.test(subject)
}

export function prNumber(subject) {
  const m = /\(#(\d+)\)\s*$/.exec(subject) ?? /^Merge pull request #(\d+)/.exec(subject)
  return m ? m[1] : ''
}

/**
 * Pure validation. `commits` = [{sha, subject}] up to the cutoff, `history` =
 * Set of every sha on the history, `propertyExists(name)` = boolean.
 * Returns a list of failure strings (empty = valid).
 */
export function checkLedger({ ledger, commits, history, propertyExists }) {
  const failures = []
  const classes = ledger.classes ?? {}
  const fixes = ledger.fixes ?? {}
  for (const { sha, subject } of commits) {
    if (isFixSubject(subject) && !fixes[sha]) {
      failures.push(`missing entry: ${sha.slice(0, 8)} ${subject}`)
    }
  }
  for (const [sha, entry] of Object.entries(fixes)) {
    const id = sha.slice(0, 8)
    if (!history.has(sha)) failures.push(`${id}: sha is not on the history`)
    if (entry.class === null) {
      if (!REASONS.includes(entry.reason)) {
        failures.push(`${id}: null class needs a reason from ${REASONS.join('|')}`)
      }
    } else if (!(entry.class in classes)) {
      failures.push(`${id}: unknown class "${entry.class}"`)
    }
    if (entry.property != null && !propertyExists(entry.property)) {
      failures.push(`${id}: property "${entry.property}" not found under rust/, tests/ or src/`)
    }
  }
  return failures
}

export function summarize(ledger) {
  const counts = {}
  let behavioural = 0
  let withProperty = 0
  for (const e of Object.values(ledger.fixes)) {
    if (e.class === null) continue
    counts[e.class] = (counts[e.class] ?? 0) + 1
    behavioural += 1
    if (e.property) withProperty += 1
  }
  return { counts, behavioural, withProperty }
}

const git = (...args) =>
  execFileSync('git', args, { cwd: repoRoot, encoding: 'utf8', maxBuffer: 1 << 28 }).trim()

function readCommits(ref) {
  return git('log', '--format=%H%x09%s', ref)
    .split('\n')
    .filter(Boolean)
    .map((line) => {
      const [sha, ...rest] = line.split('\t')
      return { sha, subject: rest.join('\t') }
    })
}

function* walk(dir) {
  for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
    if (['node_modules', 'target', '.git'].includes(ent.name)) continue
    const p = path.join(dir, ent.name)
    if (ent.isDirectory()) yield* walk(p)
    else if (/\.(rs|ts|tsx|mjs|js)$/.test(ent.name)) yield p
  }
}

function makePropertyExists() {
  const files = ['rust', 'tests', 'src'].flatMap((d) => {
    const dir = path.join(repoRoot, d)
    return fs.existsSync(dir) ? [...walk(dir)] : []
  })
  const text = files.map((f) => fs.readFileSync(f, 'utf8')).join('\n')
  return (name) => new RegExp(`\\b${name.replace(/[^\w]/g, '')}\\b`).test(text)
}

function main() {
  const check = process.argv.includes('--check')
  const ledger = JSON.parse(fs.readFileSync(ledgerPath, 'utf8'))
  if (git('rev-parse', '--is-shallow-repository') === 'true') {
    if (check) {
      process.stderr.write('fix-ledger: skipped: shallow clone (full history is required)\n')
      return 0
    }
    process.stderr.write('fix-ledger: shallow clone, the table below may be incomplete\n')
  }

  if (check) {
    const commits = readCommits(ledger.cutoff)
    const failures = checkLedger({
      ledger,
      commits,
      history: new Set(commits.map((c) => c.sha)),
      propertyExists: makePropertyExists(),
    })
    if (failures.length) {
      process.stderr.write(`fix-ledger: ${failures.length} problem(s)\n${failures.join('\n')}\n`)
      return 1
    }
    process.stdout.write(`fix-ledger: ok (${Object.keys(ledger.fixes).length} entries)\n`)
    return 0
  }

  const subjects = new Map(readCommits(ledger.cutoff).map((c) => [c.sha, c.subject]))
  const rows = ['| sha | PR | class | property / reason | subject |', '|---|---|---|---|---|']
  for (const [sha, e] of Object.entries(ledger.fixes)) {
    const subject = (subjects.get(sha) ?? '').replace(/\|/g, '\\|')
    rows.push(
      `| ${sha.slice(0, 8)} | ${prNumber(subject)} | ${e.class ?? '-'} | ${e.class === null ? e.reason : (e.property ?? '')} | ${subject} |`
    )
  }
  const { counts, behavioural, withProperty } = summarize(ledger)
  const summary = Object.entries(counts).map(([c, n]) => `- ${c}: ${n}`)
  process.stdout.write(
    `${rows.join('\n')}\n\n${summary.join('\n')}\n\nbehavioural fixes with a property: ${withProperty}/${behavioural} (${behavioural ? Math.round((100 * withProperty) / behavioural) : 0}%)\n`
  )
  return 0
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  process.exit(main())
}
