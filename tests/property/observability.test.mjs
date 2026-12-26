import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import path from 'node:path'
import test from 'node:test'
import {
  collectRecorded,
  jsonExprs,
  promqlTokens,
  rustViews,
  scanRustSource,
  seriesProblem,
  stripTestItems,
} from '../../scripts/check-metrics-contract.mjs'

const root = path.resolve(import.meta.dirname, '../..')

test('prop_contract_drift_prometheus_alerts_preserve_signal_identity', () => {
  execFileSync(process.execPath, ['scripts/check-prometheus-rules.mjs'], {
    cwd: root,
    stdio: 'inherit',
  })
})

test('prop_contract_drift_latency_dashboard_buckets_resolve', () => {
  // A historical checkout can be observed without using its checker as the oracle.
  const source = process.env.FORGE_OBSERVABILITY_SOURCE ?? root
  const read = (file) => readFileSync(path.join(source, file), 'utf8')
  const server = 'rust/bins/server/src/main.rs'
  const dashboard = 'ops/grafana/orchestration-release-gate-dashboard.json'
  const families = [
    'agentforge_orchestration_assignment_publish_seconds',
    'agentforge_orchestration_result_apply_seconds',
  ]
  const expected = families.map((family) => `${family}_bucket`)
  const names = new Set(
    jsonExprs(read(dashboard))
      .filter(({ text }) => text.startsWith('histogram_quantile('))
      .flatMap(({ text }) => promqlTokens(text).map(({ name }) => name))
      .filter((name) => expected.includes(name))
  )
  assert.deepEqual(names, new Set(expected), 'both latency panels query their bucket series')

  const catalog = collectRecorded(source)
  // Buckets configured by another exporter do not qualify the API server's series.
  const configuration = scanRustSource(stripTestItems(rustViews(read(server))), server)
  assert.deepEqual(configuration.problems, [])
  catalog.bucketed = configuration.bucketed
  for (const family of families) assert.ok(catalog.types.get(family)?.has('histogram'), family)
  assert.deepEqual(
    expected.map((name) => seriesProblem(name, catalog)).filter(Boolean),
    [],
    'latency panels require both histograms to be bucketed in the API server'
  )
})
