import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'

import {
  compareFindings,
  findingsFromReport,
  runUnusedCheck,
} from '../../../scripts/check-unused-baseline.mjs'

let tempRoots: string[] = []

afterEach(() => {
  for (const root of tempRoots) fs.rmSync(root, { recursive: true, force: true })
  tempRoots = []
})

function sink() {
  let text = ''
  return { write: (chunk: string) => (text += chunk), text: () => text }
}

const report = {
  issues: [
    {
      file: 'package.json',
      owners: [{ name: '@team' }],
      dependencies: [{ name: 'left-pad', line: 3, col: 6, pos: 40 }],
      exports: [],
    },
    {
      file: 'src/app/a.ts',
      owners: [],
      files: [{ name: 'src/app/a.ts' }],
      exports: [{ name: 'helper', line: 1, col: 1, pos: 0 }],
      duplicates: [[{ name: 'a' }, { name: 'b' }]],
    },
  ],
}

describe('check-unused-baseline.mjs', () => {
  it('reduces a knip report to stable finding lines without positions', () => {
    expect(findingsFromReport(report)).toEqual([
      'dependencies package.json left-pad',
      'duplicates src/app/a.ts a|b',
      'exports src/app/a.ts helper',
      'files src/app/a.ts src/app/a.ts',
    ])
  })

  it('reports only findings missing from the baseline as added', () => {
    expect(compareFindings(['x', 'y'], ['y', 'z'])).toEqual({ added: ['x'], removed: ['z'] })
  })

  it('rejects unrecognized scanner reports instead of treating them as empty', () => {
    expect(() => findingsFromReport({ unexpected: [] })).toThrow('Unrecognized Knip JSON output')
  })

  function baselineWith(findings: string[]) {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), 'unused-baseline-'))
    tempRoots.push(root)
    const baselineFile = path.join(root, 'knip-baseline.json')
    fs.writeFileSync(baselineFile, JSON.stringify(findings))
    return baselineFile
  }
  const all = findingsFromReport(report)

  it('--show-all reports every finding even when all are known', () => {
    const stdout = sink()
    const code = runUnusedCheck({
      argv: ['--show-all'],
      report,
      baselineFile: baselineWith(all),
      stdout,
      stderr: sink(),
    })
    expect(code).toBe(0)
    expect(stdout.text().split('\n').slice(0, all.length)).toEqual(all)
  })

  it('fails on a new finding and passes when every finding is known', () => {
    const run = (baselineFile: string, stderr = sink()) =>
      runUnusedCheck({ argv: [], report, baselineFile, stdout: sink(), stderr })

    expect(run(baselineWith(all))).toBe(0)

    const stderr = sink()
    expect(run(baselineWith(all.slice(1)), stderr)).toBe(1)
    expect(stderr.text()).toContain('- dependencies package.json left-pad')
  })

  it('--write only shrinks the baseline and never adds new findings', () => {
    const fixed = 'exports src/app/gone.ts oldHelper'
    const baselineFile = baselineWith([fixed, ...all.slice(1)])
    const code = runUnusedCheck({
      argv: ['--write'],
      report,
      baselineFile,
      stdout: sink(),
      stderr: sink(),
    })
    // The new finding (all[0]) still fails the run and stays out of the baseline.
    expect(code).toBe(1)
    expect(JSON.parse(fs.readFileSync(baselineFile, 'utf8'))).toEqual(all.slice(1))
  })

  it('reports a new unused enum member even when another enum has the same member', () => {
    const file = 'src/status.ts'
    const ready = (namespace: string) => ({ namespace, name: 'Ready' })
    const known = findingsFromReport({ issues: [{ file, enumMembers: [ready('First')] }] })
    const report = { issues: [{ file, enumMembers: [ready('First'), ready('Second')] }] }
    const stderr = sink()
    expect(
      runUnusedCheck({
        argv: [],
        report,
        baselineFile: baselineWith(known),
        stdout: sink(),
        stderr,
      })
    ).toBe(1)
    expect(stderr.text()).toContain('enumMembers src/status.ts Second.Ready')
  })

  it('keys duplicate exports independently of member order', () => {
    const swapped = {
      issues: [{ file: 'src/app/a.ts', duplicates: [[{ name: 'b' }, { name: 'a' }]] }],
    }
    expect(findingsFromReport(swapped)).toEqual(['duplicates src/app/a.ts a|b'])
  })

  it('fails closed when the baseline file is missing', () => {
    const stderr = sink()
    const code = runUnusedCheck({
      argv: [],
      report,
      baselineFile: path.join(os.tmpdir(), 'does-not-exist-knip-baseline.json'),
      stdout: sink(),
      stderr,
    })
    expect(code).toBe(1)
    expect(stderr.text()).toContain('is missing')
  })
})
