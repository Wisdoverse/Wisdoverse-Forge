#!/usr/bin/env node
// Bundle budget gate (#1402).
//
// Reads the built client in `dist/`, measures the gzip size of the entry
// scripts (every external `<script type="module" src>` in dist/index.html,
// summed) and of all JavaScript (`.js` and `.mjs`), and fails when either
// exceeds the absolute budget in `scripts/bundle-budget.json`. Runs in the
// required "Build Client" CI job. On pull requests, --base-dist also limits
// growth in each metric to 5% of the same measurement on the base build.
//
// To raise a budget deliberately, edit scripts/bundle-budget.json in the same
// PR and say why in the PR description.

import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath, pathToFileURL, URL } from 'node:url'
import { parseArgs } from 'node:util'
import zlib from 'node:zlib'
import { JSDOM } from 'jsdom'

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const BUDGET_FILE = 'scripts/bundle-budget.json'
const MAX_GROWTH_PERCENT = 5

function gzipSize(file) {
  return zlib.gzipSync(fs.readFileSync(file), { level: 9 }).length
}

function listJs(dir) {
  return fs
    .readdirSync(dir, { recursive: true })
    .map((entry) => path.join(dir, String(entry)))
    .filter((file) => /\.m?js$/.test(file) && fs.statSync(file).isFile())
}

// Parse the built document with script execution and resource loading disabled.
export function entryScriptSources(html) {
  const { window } = new JSDOM(html)
  const sources = new Set()
  for (const script of window.document.scripts) {
    if (script.getAttribute('type')?.toLowerCase() !== 'module' || script.closest('noscript')) {
      continue
    }
    const src = script.getAttribute('src')
    if (src) sources.add(src)
  }
  window.close()
  return [...sources]
}

// Maps a script src to a file in distDir whatever the Vite `base` prefix is:
// drop leading path segments until the remaining suffix names a real file.
// Returns null when nothing matches, so the caller fails closed.
export function resolveInDist(distDir, src) {
  const urlPath = /^[a-z][a-z0-9+.-]*:\/\//i.test(src) ? new URL(src).pathname : src
  const segments = urlPath
    .split(/[?#]/)[0]
    .split('/')
    .filter((part) => part && part !== '.')
  if (segments.includes('..')) return null
  for (let i = 0; i < segments.length; i += 1) {
    const candidate = path.join(distDir, ...segments.slice(i))
    if (fs.statSync(candidate, { throwIfNoEntry: false })?.isFile()) return candidate
  }
  return null
}

// Returns { entry, entryGzip, totalJsGzip, jsFiles } or { error }.
export function measureDist(distDir) {
  if (distDir === '') return { error: 'The build output directory is empty.' }
  const indexHtml = path.join(distDir, 'index.html')
  if (!fs.existsSync(indexHtml)) {
    return { error: `No build output: ${indexHtml} is missing. Run \`npm run build\` first.` }
  }
  const sources = entryScriptSources(fs.readFileSync(indexHtml, 'utf8'))
  if (sources.length === 0) {
    return { error: 'No entry chunk: dist/index.html has no <script type="module" src="...">.' }
  }
  const entryFiles = []
  for (const src of sources) {
    const file = resolveInDist(distDir, src)
    if (!file) {
      return { error: `No entry chunk: dist/index.html points at ${src}, which is not in dist/.` }
    }
    entryFiles.push(file)
  }
  const jsFiles = listJs(distDir)
  if (jsFiles.length === 0) {
    return { error: `No JavaScript files (.js or .mjs) in ${distDir}.` }
  }
  return {
    entry: entryFiles
      .map((file) => path.relative(distDir, file).split(path.sep).join('/'))
      .join(', '),
    entryGzip: entryFiles.reduce((sum, file) => sum + gzipSize(file), 0),
    totalJsGzip: jsFiles.reduce((sum, file) => sum + gzipSize(file), 0),
    jsFiles: jsFiles.length,
  }
}

// Pure comparison: returns { ok, rows, errors }.
export function checkBudgets(measured, budgets, baseline) {
  const rows = [
    {
      label: `entry scripts (${measured.entry})`,
      size: measured.entryGzip,
      budget: budgets.entryGzipBytes,
      baseSize: baseline?.entryGzip,
    },
    {
      label: `all JS (${measured.jsFiles} files)`,
      size: measured.totalJsGzip,
      budget: budgets.totalJsGzipBytes,
      baseSize: baseline?.totalJsGzip,
    },
  ]
  const errors = []
  for (const row of rows) {
    if (!Number.isInteger(row.budget) || row.budget <= 0) {
      errors.push(`Budget for ${row.label} is missing or not a positive integer in ${BUDGET_FILE}.`)
    } else if (row.size > row.budget) {
      errors.push(
        `${row.label} is ${row.size} bytes gzip, over its budget of ${row.budget} bytes ` +
          `by ${row.size - row.budget}. Shrink the bundle, or raise the budget in ${BUDGET_FILE} ` +
          'in this PR and give the reason in the PR description.'
      )
    }
    if (row.baseSize !== undefined && row.size * 100 > row.baseSize * (100 + MAX_GROWTH_PERCENT)) {
      errors.push(
        `${row.label} grew from ${row.baseSize} to ${row.size} bytes gzip, over ` +
          `the ${MAX_GROWTH_PERCENT}% growth limit. Shrink the bundle before merging.`
      )
    }
  }
  return { ok: errors.length === 0, rows, errors }
}

const kb = (bytes) => (Number.isInteger(bytes) ? `${(bytes / 1000).toFixed(1)} kB` : '?')

/**
 * @param {{ distDir?: string, baseDistDir?: string, budgetFile?: string, stdout?: { write(chunk: string): unknown }, stderr?: { write(chunk: string): unknown } }} [options]
 */
export function runBundleBudget({
  distDir = path.join(repoRoot, 'dist'),
  baseDistDir,
  budgetFile = path.join(repoRoot, BUDGET_FILE),
  stdout = process.stdout,
  stderr = process.stderr,
} = {}) {
  const measured = measureDist(distDir)
  if (measured.error) {
    stderr.write(`[bundle-budget] FAIL: ${measured.error}\n`)
    return 1
  }
  const baseline = baseDistDir === undefined ? undefined : measureDist(baseDistDir)
  if (baseline?.error) {
    stderr.write(`[bundle-budget] FAIL: Invalid baseline: ${baseline.error}\n`)
    return 1
  }
  const budgets = JSON.parse(fs.readFileSync(budgetFile, 'utf8'))
  const result = checkBudgets(measured, budgets, baseline)

  stdout.write(
    baseline
      ? '| Chunk | Gzip | Budget | Used | Base gzip | Change |\n|---|---|---|---|---|---|\n'
      : '| Chunk | Gzip | Budget | Used |\n|---|---|---|---|\n'
  )
  for (const row of result.rows) {
    const used = Number.isInteger(row.budget)
      ? `${((row.size / row.budget) * 100).toFixed(1)}%`
      : '?'
    const size = baseline ? `${row.size} B` : kb(row.size)
    const comparison = baseline ? ` ${row.baseSize} B | ${row.size - row.baseSize} B |` : ''
    stdout.write(`| ${row.label} | ${size} | ${kb(row.budget)} | ${used} |${comparison}\n`)
  }
  if (result.ok) {
    const limit = baseline ? ` and the ${MAX_GROWTH_PERCENT}% growth limit` : ''
    stdout.write(`[bundle-budget] OK: every chunk is within its budget${limit}.\n`)
    return 0
  }
  for (const error of result.errors) stderr.write(`[bundle-budget] FAIL: ${error}\n`)
  return 1
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const { values } = parseArgs({
    options: { dist: { type: 'string' }, 'base-dist': { type: 'string' } },
  })
  process.exitCode = runBundleBudget({ distDir: values.dist, baseDistDir: values['base-dist'] })
}
