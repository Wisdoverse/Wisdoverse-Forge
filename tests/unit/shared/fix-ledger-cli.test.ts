import { execFileSync, spawnSync } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { afterAll, beforeAll, describe, expect, it } from 'vitest'

const script = path.resolve(__dirname, '../../../scripts/fix-ledger.mjs')
const LEDGER = 'tests/property/fix-ledger.json'
// Drop inherited GIT_* variables (for example from a hook) so git uses the temp repo.
const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !k.startsWith('GIT_')))

let tmp = ''
let repo = ''
const shas: Record<string, string> = {}

const git = (cwd: string, ...args: string[]) =>
  execFileSync(
    'git',
    ['-c', 'user.name=Ledger Test', '-c', 'user.email=test@example.com', ...args],
    { cwd, env, encoding: 'utf8' }
  ).trim()

const commit = (subject: string) => {
  git(repo, 'commit', '-q', '--allow-empty', '-m', subject)
  return git(repo, 'rev-parse', 'HEAD')
}

const ledgerFor = (cutoff: string, fixes: Record<string, unknown>) => ({
  cutoff,
  classes: { 'parsing-bounds': 'x' },
  fixes,
})

const goodLedger = () =>
  ledgerFor(shas.bug, {
    [shas.bug]: { class: 'parsing-bounds', property: null },
    [shas.fix]: { class: null, property: null, reason: 'docs' },
  })

const writeLedger = (dir: string, ledger: object) =>
  fs.writeFileSync(path.join(dir, LEDGER), `${JSON.stringify(ledger, null, 2)}\n`)

// spawnSync rather than execFileSync: stderr is needed on success too (skip notice).
function run(dir: string, ...args: string[]) {
  const r = spawnSync(process.execPath, [script, ...args], {
    cwd: dir,
    env: { ...env, FIX_LEDGER_REPO: dir },
    encoding: 'utf8',
  })
  return { status: r.status, stdout: r.stdout, stderr: r.stderr }
}

beforeAll(() => {
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'fix-ledger-'))
  repo = path.join(tmp, 'repo')
  fs.mkdirSync(repo)
  git(repo, 'init', '-q', '-b', 'main')
  shas.early = commit('feat: initial')
  shas.fix = commit('fix(api): reject bad input')
  commit('docs: readme')
  shas.bug = commit('Handle a bug in the parser')
  fs.mkdirSync(path.join(repo, 'tests/property'), { recursive: true })
  writeLedger(repo, goodLedger())
  git(repo, 'add', LEDGER)
  shas.later = commit('chore: add the ledger')
})

afterAll(() => {
  if (tmp) fs.rmSync(tmp, { recursive: true, force: true })
})

describe('fix-ledger CLI against a throwaway repository', () => {
  it('passes a correct ledger', () => {
    writeLedger(repo, goodLedger())
    expect(run(repo, '--check')).toMatchObject({
      status: 0,
      stdout: 'fix-ledger: ok (2 entries) — 2 title-matched, 0 curated\n',
    })
  })

  it('prints separate counts for a curated ancestor, and rejects one added after the cutoff', () => {
    const ledger = goodLedger()
    const withCurated = (sha: string) => ({
      ...ledger,
      curated: [{ sha, reason: 'Corrects a historical parser bug' }],
      fixes: { ...ledger.fixes, [sha]: { class: 'parsing-bounds', property: null } },
    })
    writeLedger(repo, withCurated(shas.early))
    expect(run(repo, '--check')).toMatchObject({
      status: 0,
      stdout: 'fix-ledger: ok (3 entries) — 2 title-matched, 1 curated\n',
    })
    expect(run(repo).stdout).toContain('2 title-matched, 1 curated')
    writeLedger(repo, withCurated(shas.later))
    const result = run(repo, '--check')
    expect(result.status).toBe(1)
    expect(result.stderr).toContain('outside the cutoff ancestry')
    writeLedger(repo, goodLedger())
  })

  it('fails on a missing entry', () => {
    writeLedger(
      repo,
      ledgerFor(shas.bug, { [shas.bug]: { class: 'parsing-bounds', property: null } })
    )
    const r = run(repo, '--check')
    expect(r.status).toBe(1)
    expect(r.stderr).toContain(`missing entry: ${shas.fix.slice(0, 8)}`)
    writeLedger(repo, goodLedger())
  })

  it('fails when the cutoff is not an ancestor of HEAD', () => {
    const side = git(repo, 'commit-tree', `${shas.bug}^{tree}`, '-m', 'fix: side branch')
    writeLedger(repo, { ...goodLedger(), cutoff: side })
    const r = run(repo, '--check')
    expect(r.status).toBe(1)
    expect(r.stderr).toContain('is not an ancestor of HEAD')
    writeLedger(repo, goodLedger())
  })

  it('rejects an annotated tag sha as the cutoff', () => {
    git(repo, 'tag', '-a', 'v1', '-m', 'release', shas.bug)
    const tag = git(repo, 'rev-parse', 'v1')
    expect(tag).not.toBe(shas.bug)
    writeLedger(repo, { ...goodLedger(), cutoff: tag })
    const r = run(repo, '--check')
    expect(r.status).toBe(1)
    expect(r.stderr).toContain('is not a commit')
    writeLedger(repo, goodLedger())
  })

  it('prints every row and the summary through a pipe', () => {
    writeLedger(repo, goodLedger())
    const r = run(repo)
    expect(r.status).toBe(0)
    for (const sha of [shas.bug, shas.fix]) expect(r.stdout).toContain(`| ${sha.slice(0, 8)} |`)
    expect(r.stdout.trimEnd().split('\n').at(-1)).toBe(
      'behavioural fixes with a property: 0/1 (0%)'
    )
  })

  it('skips the check in a shallow clone and still prints the table', () => {
    const shallow = path.join(tmp, 'shallow')
    git(tmp, 'clone', '-q', '--depth', '1', `file://${repo}`, shallow)
    // A file named like a ref must not be read as a revision.
    fs.writeFileSync(path.join(shallow, 'HEAD'), 'not a ref\n')
    expect(run(shallow, '--check')).toMatchObject({
      status: 0,
      stdout: '',
      stderr: 'fix-ledger: skipped: shallow clone (full history is required)\n',
    })
    const table = run(shallow)
    expect(table.status).toBe(0)
    expect(table.stdout).toContain(`| ${shas.bug.slice(0, 8)} |`)
  })
})
