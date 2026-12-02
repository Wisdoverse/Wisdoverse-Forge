import { readFile } from 'node:fs/promises'

const metric = 'http_request_duration_seconds'
const sample = /^http_request_duration_seconds_(bucket|count)\{(.*)\}[ \t]+(\d+)$/
const help = `Prerequisites: Node.js 24 and two successful API /metrics scrapes.
Usage: node scripts/measure-api-latency.mjs before.prom after.prom
Capture both snapshots from the same API instance without a restart or rollout.
The JSON report lists observation counts and estimated p95 and p99 in milliseconds.
A null percentile has no finite estimate. See docs/runbooks/performance-baseline.md.
`

function parseSnapshot(text, snapshot) {
  const routes = new Map()
  if (!/^# TYPE \w+ \w+\r?$/m.test(text)) {
    throw new Error(
      `${snapshot} is missing Prometheus metric types. Capture a successful /metrics scrape.`
    )
  }
  for (const [index, rawLine] of text.split('\n').entries()) {
    const line = rawLine.trim()
    if (!line.startsWith(`${metric}_bucket`) && !line.startsWith(`${metric}_count`)) continue
    const invalid = () =>
      new Error(`${snapshot} has an invalid histogram sample on line ${index + 1}.`)
    const match = sample.exec(line)
    if (!match) throw invalid()
    const [, kind, rawLabels, rawValue] = match
    const labels = new Map()
    const labelPattern = /(\w+)="((?:[^"\\]|\\[n"\\])*)"(,|$)/gy
    let offset = 0
    while (offset < rawLabels.length) {
      const label = labelPattern.exec(rawLabels)
      if (
        !label ||
        labels.has(label[1]) ||
        (label[3] && labelPattern.lastIndex === rawLabels.length)
      ) {
        throw invalid()
      }
      labels.set(label[1], JSON.parse(`"${label[2]}"`))
      offset = labelPattern.lastIndex
    }
    const route = labels.get('path')
    const method = labels.get('method')
    const boundary = labels.get('le')
    const value = Number(rawValue)
    if (!route || !method || !Number.isSafeInteger(value)) throw invalid()
    const key = JSON.stringify([method, route])
    if (!routes.has(key)) routes.set(key, { method, route, buckets: new Map() })
    const histogram = routes.get(key)
    if (kind === 'count') {
      if (labels.size !== 2 || histogram.count !== undefined) throw invalid()
      histogram.count = value
      continue
    }
    const upper = boundary === '+Inf' ? Infinity : Number(boundary)
    if (
      labels.size !== 3 ||
      !boundary ||
      !(upper > 0) ||
      (upper === Infinity && boundary !== '+Inf')
    ) {
      throw invalid()
    }
    if (histogram.buckets.has(upper)) throw invalid()
    histogram.buckets.set(upper, value)
  }
  return routes
}

function percentileMs(buckets, observations, quantile) {
  const rank = observations * quantile
  let lower = 0
  let previous = 0
  for (const [upper, cumulative] of buckets) {
    if (cumulative >= rank) {
      if (upper === Infinity) return null
      return 1000 * (lower + ((rank - previous) / (cumulative - previous)) * (upper - lower))
    }
    lower = upper
    previous = cumulative
  }
  return null
}

function isComplete({ buckets, count }) {
  if (count === undefined || buckets.size < 2 || buckets.get(Infinity) !== count) return false
  let previous = 0
  for (const boundary of [...buckets.keys()].sort((a, b) => a - b)) {
    const current = buckets.get(boundary)
    if (current < previous) return false
    previous = current
  }
  return true
}

function summarize(before, after) {
  const { method, route } = after ?? before
  const result = { method, route, observations: null, p95Ms: null, p99Ms: null }
  if (!before || !after) return { ...result, status: before ? 'missing_after' : 'missing_before' }
  if (!isComplete(before) || !isComplete(after)) return { ...result, status: 'invalid_histogram' }

  const boundaries = [...after.buckets.keys()].sort((a, b) => a - b)
  if (
    before.buckets.size !== boundaries.length ||
    boundaries.some((upper) => !before.buckets.has(upper))
  ) {
    return { ...result, status: 'changed_buckets' }
  }
  const buckets = boundaries.map((upper) => [
    upper,
    after.buckets.get(upper) - before.buckets.get(upper),
  ])
  if (buckets.some(([, cumulative]) => cumulative < 0)) {
    return { ...result, status: 'counter_decreased' }
  }
  let previous = 0
  for (const [, cumulative] of buckets) {
    if (cumulative < previous) return { ...result, status: 'invalid_delta' }
    previous = cumulative
  }
  const observations = after.count - before.count
  if (observations === 0) return { ...result, observations, status: 'no_observations' }
  const p95Ms = percentileMs(buckets, observations, 0.95)
  const p99Ms = percentileMs(buckets, observations, 0.99)
  const status = p95Ms === null || p99Ms === null ? 'above_finite_buckets' : 'ok'
  return { ...result, observations, p95Ms, p99Ms, status }
}

async function main(args) {
  if (args.length === 1 && args[0] === '--help') {
    process.stdout.write(help)
    return
  }
  if (args.length !== 2 || args.some((arg) => arg.startsWith('--'))) {
    throw new Error('Supply before and after snapshot files. Run with --help for usage.')
  }
  const [beforeText, afterText] = await Promise.all(args.map((path) => readFile(path, 'utf8')))
  const before = parseSnapshot(beforeText, 'Before snapshot')
  const after = parseSnapshot(afterText, 'After snapshot')
  const keys = [...new Set([...before.keys(), ...after.keys()])].sort()
  if (keys.length === 0) {
    throw new Error(
      'Both snapshots lack API latency histograms. Capture fresh snapshots after API traffic.'
    )
  }
  const routes = keys.map((key) => summarize(before.get(key), after.get(key)))
  process.stdout.write(`${JSON.stringify({ metric, routes }, null, 2)}\n`)
}

try {
  await main(process.argv.slice(2))
} catch (error) {
  process.stderr.write(`API latency measurement failed: ${error.message}\n`)
  process.exitCode = 1
}
