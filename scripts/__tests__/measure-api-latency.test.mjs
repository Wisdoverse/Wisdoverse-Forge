import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'
import { fileURLToPath, URL } from 'node:url'

const script = fileURLToPath(new URL('../measure-api-latency.mjs', import.meta.url))
const metric = 'http_request_duration_seconds'
const bounds = [0.025, 0.05, 0.1, 0.25, 0.5, 1, 2, 5, '+Inf']

function histogram(method, path, counts, boundaries = bounds) {
  const labels = `method="${method}",path=${JSON.stringify(path)}`
  return [
    ...boundaries.map((bound, i) => `${metric}_bucket{${labels},le="${bound}"} ${counts[i]}`),
    `${metric}_sum{${labels}} 2.3`,
    `${metric}_count{${labels}} ${counts.at(-1)}`,
  ].join('\n')
}

function run(t, before, after) {
  const folder = mkdtempSync(join(tmpdir(), 'api-latency-'))
  t.after(() => rmSync(folder, { recursive: true, force: true }))
  const beforePath = join(folder, 'before.prom')
  const afterPath = join(folder, 'after.prom')
  writeFileSync(beforePath, before)
  writeFileSync(afterPath, after)
  return spawnSync(process.execPath, [script, beforePath, afterPath], { encoding: 'utf8' })
}

function scrape(...histograms) {
  return `# TYPE unrelated counter\nunrelated 2\n# TYPE ${metric} histogram\n${histograms.join('\n')}\n`
}

test('reports interval percentiles by method and matched route', (t) => {
  const path = '/api/v1/tasks/{id}'
  const baseline = bounds.map(() => 1000)
  const before = scrape(histogram('GET', path, baseline), histogram('POST', path, baseline))
  const after = scrape(
    histogram('POST', path, [1000, 1000, 1010, 1010, 1010, 1010, 1010, 1096, 1100]),
    histogram('GET', path, [1001, 1010, 1020, 1050, 1080, 1096, 1098, 1099, 1100])
  )
  const result = run(t, before, after.replaceAll('\n', '\r\n'))
  assert.equal(result.status, 0, result.stderr)
  const report = JSON.parse(result.stdout)
  assert.equal(report.metric, metric)
  assert.deepEqual(report.routes, [
    { method: 'GET', route: path, observations: 100, p95Ms: 968.75, p99Ms: 5000, status: 'ok' },
    {
      method: 'POST',
      route: path,
      observations: 100,
      p95Ms: 1000 * (2 + (85 / 86) * 3),
      p99Ms: null,
      status: 'above_finite_buckets',
    },
  ])
})

test('leaves estimates null when a route cannot be compared', (t) => {
  const baseline = bounds.map(() => 10)
  const before = scrape(
    ...['empty', 'gone', 'reset', 'schema', 'bad'].map((path) =>
      histogram('GET', `/${path}`, baseline)
    ),
    histogram('GET', '/delta', [10, 10, 10, 10, 10, 10, 10, 10, 11])
  )
  const after = scrape(
    histogram('GET', '/empty', baseline),
    histogram('GET', '/new', baseline),
    histogram(
      'GET',
      '/reset',
      bounds.map(() => 5)
    ),
    histogram('GET', '/schema', [11, 12], [0.1, '+Inf']),
    histogram('GET', '/bad', baseline).replace('le="+Inf"} 10', 'le="+Inf"} 11'),
    histogram('GET', '/delta', [11, 11, 11, 11, 11, 11, 11, 11, 11])
  )
  const result = run(t, before, after)
  assert.equal(result.status, 0, result.stderr)
  assert.deepEqual(
    JSON.parse(result.stdout).routes.map(({ route, status, observations, p95Ms, p99Ms }) => [
      route,
      status,
      observations,
      p95Ms,
      p99Ms,
    ]),
    [
      ['/bad', 'invalid_histogram', null, null, null],
      ['/delta', 'invalid_delta', null, null, null],
      ['/empty', 'no_observations', 0, null, null],
      ['/gone', 'missing_after', null, null, null],
      ['/new', 'missing_before', null, null, null],
      ['/reset', 'counter_decreased', null, null, null],
      ['/schema', 'changed_buckets', null, null, null],
    ]
  )
})

test('rejects failed scrapes and missing histogram data', (t) => {
  const result = run(t, '{"error":"Forbidden"}', scrape())
  assert.equal(result.status, 1)
  assert.match(result.stderr, /Before snapshot is missing Prometheus metric types/)
  assert.equal(result.stdout, '')

  const empty = run(t, scrape(), scrape())
  assert.equal(empty.status, 1)
  assert.match(empty.stderr, /Both snapshots lack API latency histograms/)
})
