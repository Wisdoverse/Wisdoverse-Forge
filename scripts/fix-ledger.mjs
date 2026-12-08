#!/usr/bin/env node
// Fix ledger: maps every past bug-fix commit to a property-test class.
//
//   node scripts/fix-ledger.mjs          print the ledger as a markdown table
//   node scripts/fix-ledger.mjs --check  validate tests/property/fix-ledger.json
//
// The mapping lives in tests/property/fix-ledger.json. This is a local helper,
// not a CI gate. See CONTRIBUTING.md ("Fix ledger").
//
// FIX_LEDGER_REPO (optional) points at another repository root; its ledger is
// read from the same relative path. The script's tests use it.

import { execFileSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const repoRoot = path.resolve(
  process.env.FIX_LEDGER_REPO || path.join(path.dirname(fileURLToPath(import.meta.url)), '..')
)
const ledgerPath = path.join(repoRoot, 'tests/property/fix-ledger.json')
const FIX_SUBJECT = /\bfix|bug/i
const FULL_SHA = /^[0-9a-f]{40}$/
const PROPERTY_NAME = /^prop_[a-z0-9_]+$/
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

export function isFullSha(value) {
  return typeof value === 'string' && FULL_SHA.test(value)
}

// Source lines with `//` comments and `/* */` blocks blanked out (index kept).
function codeLines(source) {
  let inBlock = false
  return source.split('\n').map((raw) => {
    let line = ''
    let rest = raw
    while (rest) {
      if (inBlock) {
        const end = rest.indexOf('*/')
        if (end < 0) break
        inBlock = false
        rest = rest.slice(end + 2)
        continue
      }
      const start = rest.search(/\/\/|\/\*/)
      if (start < 0) {
        line += rest
        break
      }
      line += rest.slice(0, start)
      if (rest.startsWith('//', start)) break
      inBlock = true
      rest = rest.slice(start + 2)
    }
    return line.trim()
  })
}

const RUST_TEST_ATTR = /^#\[(?:tokio::test|sqlx::test|test)\b/

function hasRustTest(name, lines) {
  const fn = new RegExp(
    `^(?:pub(?:\\([^)]*\\))?\\s+)?(?:async\\s+)?fn\\s+${name}\\s*(?:<[^>]*>)?\\s*\\(`
  )
  let depth = 0
  let proptestDepth = -1
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i]
    if (proptestDepth < 0 && /\bproptest!\s*\{/.test(line)) proptestDepth = depth
    if (fn.test(line)) {
      const attrs = []
      for (let j = i - 1; j >= 0 && (lines[j] === '' || lines[j].startsWith('#[')); j--) {
        if (lines[j]) attrs.push(lines[j])
      }
      const inProptest = proptestDepth >= 0 && depth > proptestDepth
      const ignored = attrs.some((a) => /^#\[ignore\b/.test(a))
      if (!ignored && (inProptest || attrs.some((a) => RUST_TEST_ATTR.test(a)))) return true
    }
    depth += (line.match(/\{/g) ?? []).length - (line.match(/\}/g) ?? []).length
    if (proptestDepth >= 0 && depth <= proptestDepth) proptestDepth = -1
  }
  return false
}

function hasTsTest(name, lines) {
  // it/test, optionally .only/.concurrent/.sequential or .each(...)(; never
  // .skip/.todo/xit/xtest, and the title must be one literal equal to `name`.
  const call = new RegExp(
    `^(?:it|test)(?:\\.(?:only|concurrent|sequential))*(?:\\.each\\(.*\\))?\\(\\s*(['"\`])${name}\\1\\s*[,)]`
  )
  return lines.some((line) => call.test(line))
}

/**
 * True when `sources` (array of file texts) declares a runnable test named
 * `name`: a Rust `fn name(` under a test attribute or inside `proptest! {}`
 * (not `#[ignore]`), or a TS `it('name'` / `test('name'` call. `name` must be
 * a legal property identifier; anything else is never found.
 */
// shortcut: line-based matcher, not a parser; upgrade to a real parser if a property is ever credited wrongly
export function hasPropertyTest(name, sources) {
  if (!PROPERTY_NAME.test(name)) return false
  return sources.some((s) => {
    const lines = codeLines(s)
    return hasRustTest(name, lines) || hasTsTest(name, lines)
  })
}

/**
 * Pure validation. `commits` = [{sha, subject}] for the cutoff's full
 * ancestry; `propertyExists(name)` = boolean, called only for legal names.
 * Returns a list of failure strings (empty = valid).
 */
export function checkLedger({ ledger, commits, propertyExists }) {
  const failures = []
  const classes = ledger.classes ?? {}
  const fixes = ledger.fixes ?? {}
  if (!isFullSha(ledger.cutoff)) failures.push('cutoff must be a full 40-hex commit sha')
  if (Object.keys(fixes).length === 0) failures.push('ledger has no entries')
  const ancestry = new Map(commits.map(({ sha, subject }) => [sha, subject]))
  const matching = new Set()
  for (const [sha, subject] of ancestry) {
    if (!isFixSubject(subject)) continue
    matching.add(sha)
    if (!Object.hasOwn(fixes, sha)) failures.push(`missing entry: ${sha.slice(0, 8)} ${subject}`)
  }
  const curated = new Set()
  if (ledger.curated !== undefined && !Array.isArray(ledger.curated)) {
    failures.push('curated fixes must be an array')
  }
  for (const item of Array.isArray(ledger.curated) ? ledger.curated : []) {
    const { sha, reason } = item ?? {}
    if (!isFullSha(sha)) {
      failures.push('curated fix must have a full 40-hex commit sha')
      continue
    }
    const id = sha.slice(0, 8)
    if (curated.has(sha)) failures.push(`${id}: duplicate curated fix`)
    curated.add(sha)
    if (!ancestry.has(sha)) failures.push(`${id}: curated fix is outside the cutoff ancestry`)
    if (matching.has(sha)) failures.push(`${id}: title-matched fix must not be curated`)
    if (typeof reason !== 'string' || reason.trim() === '') {
      failures.push(`${id}: curated fix needs an evidence reason`)
    }
    if (!Object.hasOwn(fixes, sha)) failures.push(`${id}: curated fix has no ledger entry`)
  }
  for (const [sha, entry] of Object.entries(fixes)) {
    const id = sha.slice(0, 8)
    if (!matching.has(sha) && !curated.has(sha)) {
      failures.push(`${id}: not a fix-subject commit or curated exception in the cutoff's ancestry`)
    }
    if (entry.class === null) {
      if (!REASONS.includes(entry.reason)) {
        failures.push(`${id}: null class needs a reason from ${REASONS.join('|')}`)
      }
    } else if (typeof entry.class !== 'string' || !Object.hasOwn(classes, entry.class)) {
      failures.push(`${id}: unknown class "${entry.class}"`)
    }
    if (entry.property != null) {
      if (typeof entry.property !== 'string' || !PROPERTY_NAME.test(entry.property)) {
        failures.push(`${id}: property "${entry.property}" must match ${PROPERTY_NAME}`)
      } else if (!propertyExists(entry.property)) {
        failures.push(
          `${id}: property "${entry.property}" has no test declaration under rust/, tests/ or src/`
        )
      }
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

const gitOk = (...args) => {
  try {
    execFileSync('git', args, { cwd: repoRoot, stdio: 'ignore' })
    return true
  } catch {
    return false
  }
}

// `ref` is HEAD or a validated full sha, so it can never be read as an option;
// the trailing `--` stops a file named like a ref from being read as a path.
function readCommits(ref) {
  return git('log', '--format=%H%x09%s', ref, '--')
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

function readSources() {
  return ['rust', 'tests', 'src'].flatMap((d) => {
    const dir = path.join(repoRoot, d)
    return fs.existsSync(dir) ? [...walk(dir)].map((f) => fs.readFileSync(f, 'utf8')) : []
  })
}

function selectionCounts(ledger) {
  const curated = ledger.curated?.length ?? 0
  return `${Object.keys(ledger.fixes).length - curated} title-matched, ${curated} curated`
}

function main() {
  const check = process.argv.includes('--check')
  const ledger = JSON.parse(fs.readFileSync(ledgerPath, 'utf8'))
  const shallow = git('rev-parse', '--is-shallow-repository') === 'true'
  if (shallow && check) {
    process.stderr.write('fix-ledger: skipped: shallow clone (full history is required)\n')
    return 0
  }
  if (!isFullSha(ledger.cutoff)) {
    process.stderr.write('fix-ledger: cutoff must be a full 40-hex commit sha\n')
    return 1
  }

  if (check) {
    // Exactly `commit`: an annotated tag's sha would otherwise peel to its commit.
    if (
      !gitOk('cat-file', '-e', ledger.cutoff) ||
      git('cat-file', '-t', ledger.cutoff) !== 'commit'
    ) {
      process.stderr.write(`fix-ledger: cutoff ${ledger.cutoff} is not a commit in this clone\n`)
      return 1
    }
    if (!gitOk('merge-base', '--is-ancestor', ledger.cutoff, 'HEAD')) {
      process.stderr.write(`fix-ledger: cutoff ${ledger.cutoff} is not an ancestor of HEAD\n`)
      return 1
    }
    let sources
    const failures = checkLedger({
      ledger,
      commits: readCommits(ledger.cutoff),
      propertyExists: (name) => hasPropertyTest(name, (sources ??= readSources())),
    })
    if (failures.length) {
      process.stderr.write(`fix-ledger: ${failures.length} problem(s)\n${failures.join('\n')}\n`)
      return 1
    }
    process.stdout.write(
      `fix-ledger: ok (${Object.keys(ledger.fixes).length} entries) — ${selectionCounts(ledger)}\n`
    )
    return 0
  }

  if (shallow) {
    process.stderr.write('fix-ledger: shallow clone, subjects below may be missing\n')
  }
  // A shallow clone may not contain the cutoff, so read subjects from HEAD there.
  const subjects = new Map(
    readCommits(shallow ? 'HEAD' : ledger.cutoff).map((c) => [c.sha, c.subject])
  )
  const rows = ['| sha | PR | class | property / reason | subject |', '|---|---|---|---|---|']
  for (const [sha, e] of Object.entries(ledger.fixes)) {
    // Escape backslashes first, or a subject ending in "\" would unescape the pipe.
    const subject = (subjects.get(sha) ?? '').replace(/\\/g, '\\\\').replace(/\|/g, '\\|')
    rows.push(
      `| ${sha.slice(0, 8)} | ${prNumber(subject)} | ${e.class ?? '-'} | ${e.class === null ? e.reason : (e.property ?? '')} | ${subject} |`
    )
  }
  const { counts, behavioural, withProperty } = summarize(ledger)
  const summary = Object.entries(counts).map(([c, n]) => `- ${c}: ${n}`)
  process.stdout.write(
    `${rows.join('\n')}\n\n${selectionCounts(ledger)}\n\n${summary.join('\n')}\n\nbehavioural fixes with a property: ${withProperty}/${behavioural} (${behavioural ? Math.round((100 * withProperty) / behavioural) : 0}%)\n`
  )
  return 0
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  process.exitCode = main()
}
