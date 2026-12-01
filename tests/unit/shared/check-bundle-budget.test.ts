import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import zlib from 'node:zlib'
import { afterEach, describe, expect, it } from 'vitest'

import {
  checkBudgets,
  measureDist,
  runBundleBudget,
} from '../../../scripts/check-bundle-budget.mjs'

let tempRoots: string[] = []

function fixture(files: Record<string, string>) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'bundle-budget-'))
  tempRoots.push(root)
  for (const [file, content] of Object.entries(files)) {
    const fullPath = path.join(root, file)
    fs.mkdirSync(path.dirname(fullPath), { recursive: true })
    fs.writeFileSync(fullPath, content)
  }
  return root
}

function sink() {
  let text = ''
  return { write: (chunk: string) => (text += chunk), text: () => text }
}

const gz = (text: string) => zlib.gzipSync(text, { level: 9 }).length
const entryJs = 'export const entry = "x".repeat(10)\n'
const lazyJs = 'export const lazy = 1\n'
const builtDist = {
  'index.html':
    '<html><head><link rel="modulepreload" href="/assets/vendor-b.js">' +
    '<script type="module" crossorigin src="/assets/index-a.js"></script></head></html>',
  'assets/index-a.js': entryJs,
  'assets/vendor-b.js': lazyJs,
}

afterEach(() => {
  for (const root of tempRoots) fs.rmSync(root, { recursive: true, force: true })
  tempRoots = []
})

describe('check-bundle-budget.mjs', () => {
  it('finds the entry chunk from index.html and sums all JS', () => {
    const measured = measureDist(fixture(builtDist))
    expect(measured).toEqual({
      entry: path.join('assets', 'index-a.js'),
      entryGzip: gz(entryJs),
      totalJsGzip: gz(entryJs) + gz(lazyJs),
      jsFiles: 2,
    })
  })

  it('passes when every size is within budget', () => {
    const measured = measureDist(fixture(builtDist))
    const result = checkBudgets(measured, {
      entryGzipBytes: gz(entryJs),
      totalJsGzipBytes: gz(entryJs) + gz(lazyJs),
    })
    expect(result.ok).toBe(true)
    expect(result.errors).toEqual([])
  })

  it('fails and names the chunk, size and budget when over budget', () => {
    const measured = measureDist(fixture(builtDist))
    const result = checkBudgets(measured, { entryGzipBytes: 1, totalJsGzipBytes: 1_000_000 })
    expect(result.ok).toBe(false)
    expect(result.errors).toHaveLength(1)
    expect(result.errors[0]).toContain('entry chunk (assets')
    expect(result.errors[0]).toContain(`${gz(entryJs)} bytes gzip`)
    expect(result.errors[0]).toContain('budget of 1 bytes')
    expect(result.errors[0]).toContain('scripts/bundle-budget.json')
  })

  it('fails when a budget is missing', () => {
    const measured = measureDist(fixture(builtDist))
    const result = checkBudgets(measured, { entryGzipBytes: 1_000_000 })
    expect(result.ok).toBe(false)
    expect(result.errors[0]).toContain('missing or not a positive integer')
  })

  it('fails closed when index.html has no module entry script', () => {
    const distDir = fixture({ ...builtDist, 'index.html': '<html><body>no scripts</body></html>' })
    expect(measureDist(distDir).error).toMatch(/No entry chunk/)
  })

  it('fails closed when the entry script file is not in dist', () => {
    const distDir = fixture({ 'index.html': builtDist['index.html'], 'assets/other.js': lazyJs })
    expect(measureDist(distDir).error).toMatch(/not in dist/)
  })

  it('fails closed with exit 1 when the build output is missing', () => {
    const root = fixture({ 'budget.json': '{"entryGzipBytes":1,"totalJsGzipBytes":1}' })
    const stderr = sink()
    const code = runBundleBudget({
      distDir: path.join(root, 'dist'),
      budgetFile: path.join(root, 'budget.json'),
      stdout: sink(),
      stderr,
    })
    expect(code).toBe(1)
    expect(stderr.text()).toContain('No build output')
  })

  it('exits 1 over budget and 0 within budget end to end', () => {
    const distDir = fixture(builtDist)
    const run = (budget: object) => {
      const budgetFile = path.join(distDir, 'budget.json')
      fs.writeFileSync(budgetFile, JSON.stringify(budget))
      return runBundleBudget({ distDir, budgetFile, stdout: sink(), stderr: sink() })
    }
    expect(run({ entryGzipBytes: 10_000, totalJsGzipBytes: 10_000 })).toBe(0)
    expect(run({ entryGzipBytes: 10_000, totalJsGzipBytes: 1 })).toBe(1)
  })
})
