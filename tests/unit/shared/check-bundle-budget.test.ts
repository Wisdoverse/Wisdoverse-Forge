import { execFile } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'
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
      entry: 'assets/index-a.js',
      entryGzip: gz(entryJs),
      totalJsGzip: gz(entryJs) + gz(lazyJs),
      jsFiles: 2,
    })
  })

  it('budgets every external entry script, not only the first', () => {
    const smallFirst =
      '<script type="module" src="/assets/tiny.js"></script>' +
      '<script type="module" crossorigin src="/assets/index-a.js"></script>'
    const measured = measureDist(
      fixture({ ...builtDist, 'index.html': smallFirst, 'assets/tiny.js': lazyJs })
    )
    expect(measured.entry).toBe('assets/tiny.js, assets/index-a.js')
    expect(measured.entryGzip).toBe(gz(lazyJs) + gz(entryJs))
    expect(checkBudgets(measured, { entryGzipBytes: gz(lazyJs), totalJsGzipBytes: 1e6 }).ok).toBe(
      false
    )
  })

  it('uses the exact src across quoted and unquoted module scripts', () => {
    const html =
      '<script data-src="/assets/missing.js" type="module" src=/assets/index-a.js></script>' +
      "<script TYPE=MODULE title='x > y' src='/assets/vendor-b.js'></script>"
    const measured = measureDist(fixture({ ...builtDist, 'index.html': html }))
    expect(measured.entry).toBe('assets/index-a.js, assets/vendor-b.js')
    expect(measured.entryGzip).toBe(gz(entryJs) + gz(lazyJs))
  })

  it.each([
    '<script type="module" data-src="/assets/index-a.js"></script>',
    '<script data-type="module" src="/assets/index-a.js"></script>',
    '<script type=module-extra src="/assets/index-a.js"></script>',
    '<body><noscript><script type=module src=/assets/index-a.js></script></noscript></body>',
    '<template><script type=module src=/assets/index-a.js></script></template>',
    `<script title='type="module"' src="/assets/index-a.js"></script>`,
    `<script type="module" title='src="/assets/index-a.js"'></script>`,
    `<script>const text = '<script type="module" src="/assets/index-a.js">'</script>`,
  ])('does not count decoy module markup %s', (html) => {
    expect(measureDist(fixture({ ...builtDist, 'index.html': html })).error).toMatch(
      /No entry chunk/
    )
  })

  it('ignores a commented-out script', () => {
    const html =
      '<!-- <script type="module" src="/assets/vendor-b.js"></script> -->' + builtDist['index.html']
    const measured = measureDist(fixture({ ...builtDist, 'index.html': html }))
    expect(measured.entry).toBe('assets/index-a.js')
  })

  it('does not let an inline module mask the external entry', () => {
    const html =
      '<script type="module">import "/assets/vendor-b.js"</script>' + builtDist['index.html']
    const measured = measureDist(fixture({ ...builtDist, 'index.html': html }))
    expect(measured.entry).toBe('assets/index-a.js')
    expect(measured.entryGzip).toBe(gz(entryJs))
  })

  it('fails closed when only inline module scripts exist', () => {
    const html = '<script type="module">console.log(1)</script>'
    expect(measureDist(fixture({ ...builtDist, 'index.html': html })).error).toMatch(
      /No entry chunk/
    )
  })

  it('resolves a base-prefixed src to the file in dist', () => {
    const html = '<script type="module" crossorigin src="/forge/assets/index-a.js"></script>'
    const measured = measureDist(fixture({ ...builtDist, 'index.html': html }))
    expect(measured.entry).toBe('assets/index-a.js')
  })

  it('fails closed when a base-prefixed src matches no file', () => {
    const html = '<script type="module" src="/forge/assets/missing.js"></script>'
    expect(measureDist(fixture({ ...builtDist, 'index.html': html })).error).toMatch(/not in dist/)
  })

  it('counts .mjs files in the total', () => {
    const measured = measureDist(fixture({ ...builtDist, 'assets/worker.mjs': lazyJs }))
    expect(measured.jsFiles).toBe(3)
    expect(measured.totalJsGzip).toBe(gz(entryJs) + 2 * gz(lazyJs))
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
    expect(result.errors[0]).toContain('entry scripts (assets/index-a.js)')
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

describe('pull request bundle budget', () => {
  const script = (value: string) => `export const x = '${value}'\n`
  const base = {
    'index.html': '<script type="module" src="/entry.js"></script>',
    'entry.js': script(''),
    'lazy.mjs': script(''),
  }

  function run(head: Record<string, string>, baseDist: string) {
    const stdout = sink()
    const stderr = sink()
    const status = runBundleBudget({
      distDir: fixture(head),
      baseDistDir: baseDist,
      stdout,
      stderr,
    })
    return { status, stdout: stdout.text(), stderr: stderr.text() }
  }

  it.each([
    ['entry.js', 'ab', 0, ''],
    ['entry.js', 'abc', 1, 'entry scripts (entry.js) grew from 40 to 43 bytes gzip'],
    ['lazy.mjs', 'abcd', 0, ''],
    ['lazy.mjs', 'abcde', 1, 'all JS (2 files) grew from 80 to 85 bytes gzip'],
  ])('returns the expected status for %s with "%s"', (file, value, status, error) => {
    const result = run({ ...base, [file]: script(value) }, fixture(base))
    expect(result.status).toBe(status)
    if (error) {
      expect(result.stderr.trim()).toBe(
        `[bundle-budget] FAIL: ${error}, over the 5% growth limit. Shrink the bundle before merging.`
      )
    } else {
      expect(result.stdout).toContain('within its budget and the 5% growth limit')
      expect(result.stderr).toBe('')
    }
  })

  it('fails when the base build output is missing', () => {
    const result = run(base, fixture({}))
    expect(result.status).toBe(1)
    expect(result.stderr).toContain('Invalid baseline: No build output')
  })

  it('fails when the base build references a missing entry script', () => {
    const result = run(base, fixture({ 'index.html': base['index.html'] }))
    expect(result.status).toBe(1)
    expect(result.stderr).toContain('Invalid baseline: No entry chunk')
  })

  it('passes --dist and --base-dist to the budget gate and exits 1 on growth', async () => {
    const cli = fileURLToPath(new URL('../../../scripts/check-bundle-budget.mjs', import.meta.url))
    const dist = fixture({ ...base, 'entry.js': script('abc') })
    const baseDist = fixture(base)

    await expect(
      promisify(execFile)(process.execPath, [cli, '--dist', dist, '--base-dist', baseDist], {
        timeout: 45_000,
      })
    ).rejects.toMatchObject({
      code: 1,
      stderr: expect.stringContaining('entry scripts (entry.js) grew from 40 to 43 bytes gzip'),
    })
  }, 50_000)
})
