#!/usr/bin/env node
// Bundle budget gate (#1402).
//
// Reads the built client in `dist/`, measures the gzip size of the entry chunk
// (the `<script type="module" src>` in dist/index.html) and of all JavaScript,
// and fails when either exceeds the absolute budget in
// `scripts/bundle-budget.json`. Runs in the required "Build Client" CI job
// right after `npm run build:client`.
//
// To raise a budget deliberately, edit scripts/bundle-budget.json in the same
// PR and say why in the PR description.

import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
import zlib from 'node:zlib'

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const BUDGET_FILE = 'scripts/bundle-budget.json'

function gzipSize(file) {
  return zlib.gzipSync(fs.readFileSync(file), { level: 9 }).length
}

function listJs(dir) {
  return fs
    .readdirSync(dir, { recursive: true })
    .map((entry) => path.join(dir, String(entry)))
    .filter((file) => file.endsWith('.js') && fs.statSync(file).isFile())
}

// Returns { entry, entryGzip, totalJsGzip, jsFiles } or { error }.
export function measureDist(distDir) {
  const indexHtml = path.join(distDir, 'index.html')
  if (!fs.existsSync(indexHtml)) {
    return { error: `No build output: ${indexHtml} is missing. Run \`npm run build\` first.` }
  }
  const html = fs.readFileSync(indexHtml, 'utf8')
  const tag = html.match(/<script\b[^>]*\btype=["']module["'][^>]*>/i)
  const src = tag?.[0].match(/\bsrc=["']([^"']+)["']/i)?.[1]
  if (!src) {
    return { error: 'No entry chunk: dist/index.html has no <script type="module" src="...">.' }
  }
  const entryPath = path.join(distDir, src.replace(/^(\.\/|\/)/, '').split(/[?#]/)[0])
  if (!fs.existsSync(entryPath)) {
    return { error: `No entry chunk: dist/index.html points at ${src}, which is not in dist/.` }
  }
  const jsFiles = listJs(distDir)
  return {
    entry: path.relative(distDir, entryPath),
    entryGzip: gzipSize(entryPath),
    totalJsGzip: jsFiles.reduce((sum, file) => sum + gzipSize(file), 0),
    jsFiles: jsFiles.length,
  }
}

// Pure comparison: returns { ok, rows, errors }.
export function checkBudgets(measured, budgets) {
  const rows = [
    {
      label: `entry chunk (${measured.entry})`,
      size: measured.entryGzip,
      budget: budgets.entryGzipBytes,
    },
    {
      label: `all JS (${measured.jsFiles} files)`,
      size: measured.totalJsGzip,
      budget: budgets.totalJsGzipBytes,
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
  }
  return { ok: errors.length === 0, rows, errors }
}

const kb = (bytes) => (Number.isInteger(bytes) ? `${(bytes / 1000).toFixed(1)} kB` : '?')

export function runBundleBudget({
  distDir = path.join(repoRoot, 'dist'),
  budgetFile = path.join(repoRoot, BUDGET_FILE),
  stdout = process.stdout,
  stderr = process.stderr,
} = {}) {
  const measured = measureDist(distDir)
  if (measured.error) {
    stderr.write(`[bundle-budget] FAIL: ${measured.error}\n`)
    return 1
  }
  const budgets = JSON.parse(fs.readFileSync(budgetFile, 'utf8'))
  const result = checkBudgets(measured, budgets)

  stdout.write('| Chunk | Gzip | Budget | Used |\n|---|---|---|---|\n')
  for (const row of result.rows) {
    const used = Number.isInteger(row.budget)
      ? `${((row.size / row.budget) * 100).toFixed(1)}%`
      : '?'
    stdout.write(`| ${row.label} | ${kb(row.size)} | ${kb(row.budget)} | ${used} |\n`)
  }
  if (result.ok) {
    stdout.write('[bundle-budget] OK: every chunk is within its budget.\n')
    return 0
  }
  for (const error of result.errors) stderr.write(`[bundle-budget] FAIL: ${error}\n`)
  return 1
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  process.exit(runBundleBudget())
}
