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

  it('fails on a new finding and passes when every finding is known', () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), 'unused-baseline-'))
    tempRoots.push(root)
    const baselineFile = path.join(root, 'knip-baseline.json')
    const run = () =>
      runUnusedCheck({ argv: [], report, baselineFile, stdout: sink(), stderr: sink() })

    expect(runUnusedCheck({ argv: ['--write'], report, baselineFile, stdout: sink() })).toBe(0)
    expect(run()).toBe(0)

    const known = JSON.parse(fs.readFileSync(baselineFile, 'utf8')) as string[]
    fs.writeFileSync(baselineFile, JSON.stringify(known.slice(1)))
    const stderr = sink()
    expect(runUnusedCheck({ argv: [], report, baselineFile, stdout: sink(), stderr })).toBe(1)
    expect(stderr.text()).toContain('- dependencies package.json left-pad')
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
