import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'
import { parse } from 'yaml'
import { findingsFromScan } from '../report-rust-unused-deps.mjs'

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..')

test('prop_contract_drift_rust_unused_rows_match_scanner_exit_status', () => {
  // A complete scan exits 0 for zero rows or 1 for findings. Any mismatch,
  // malformed result or scanner diagnostic must fail the report.
  const scan = (stdout, status, stderr = '') => findingsFromScan({ stdout, status, stderr })
  const reported = JSON.stringify({
    crates: [
      { manifest_path: 'rust/Cargo.toml', package_name: 'example', unused: ['z', 'a', 'a'] },
    ],
  })
  assert.deepEqual(scan('{}\n', 0), new Set())
  assert.deepEqual(
    scan(reported, 1),
    new Set(['rust/Cargo.toml\texample\ta', 'rust/Cargo.toml\texample\tz'])
  )

  for (const [output, status, stderr, diagnostic] of [
    ['{', 0, '', /JSON/],
    ['[]', 0, '', /Unrecognized cargo-machete JSON output/],
    ['{"unexpected":[]}', 0, '', /Unrecognized cargo-machete JSON output/],
    [
      '{"crates":[{"package_name":"example","unused":["a"]}]}',
      1,
      '',
      /Unrecognized cargo-machete crate record/,
    ],
    ['{}', 1, '', /does not match the exit status/],
    [reported, 0, '', /does not match the exit status/],
    [reported, 1, 'metadata failed', /metadata failed/],
    ['{}', 2, '', /cargo-machete failed \(2\)/],
  ]) {
    assert.throws(() => scan(output, status, stderr), diagnostic)
  }
})

function fixture(t) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'forge-contract-gate-'))
  t.after(() => fs.rmSync(root, { recursive: true, force: true }))
  const file = (name) => {
    const target = path.join(root, name)
    fs.mkdirSync(path.dirname(target), { recursive: true })
    return target
  }
  return {
    copy: (name) => fs.cpSync(path.join(repo, name), file(name), { recursive: true }),
    write: (name, value) => fs.writeFileSync(file(name), value),
    run: (script, status, diagnostic) => {
      const result = spawnSync(process.execPath, [script], { cwd: root, encoding: 'utf8' })
      assert.ifError(result.error)
      assert.equal(result.signal, null)
      assert.equal(result.status, status, result.stdout + result.stderr)
      if (status === 0) {
        assert.equal(result.stderr, '')
        assert.match(result.stdout, diagnostic)
      } else {
        assert.match(result.stderr, diagnostic)
      }
    },
    root,
  }
}

test('protocol gate rejects a mismatched live message tag and accepts its restoration', (t) => {
  const repoFixture = fixture(t)
  const script = 'scripts/check-protocol-contract.mjs'
  const golden = 'tests/fixtures/ws-protocol/terminal_error.json'
  const success = /golden fixtures locked; wire baseline intact/
  for (const file of [
    script,
    'shared/types/protocol.ts',
    'rust/crates/core/src/ws_protocol.rs',
    'tests/fixtures/ws-protocol',
  ]) {
    repoFixture.copy(file)
  }

  repoFixture.run(script, 0, success)
  const fixturePath = path.join(repoFixture.root, golden)
  const frame = JSON.parse(fs.readFileSync(fixturePath, 'utf8'))
  repoFixture.write(golden, JSON.stringify({ ...frame, type: 'wrong_terminal_tag' }))
  repoFixture.run(
    script,
    1,
    /fixture terminal_error\.json declares type 'wrong_terminal_tag' but is registered as 'terminal_error'/
  )
  repoFixture.copy(golden)
  repoFixture.run(script, 0, success)
})

test('metrics gate rejects an unrecorded alert metric and accepts its restoration', (t) => {
  const repoFixture = fixture(t)
  const script = 'scripts/check-metrics-contract.mjs'
  const rules = 'docker/orchestration-alerts.yml'
  const alert =
    'groups:\n  - name: example\n    rules:\n      - alert: Example\n        expr: example_requests_total > 0\n'
  const success = /2 files checked against 1 recorded metrics; names \+ labels resolve/
  repoFixture.copy(script)
  fs.symlinkSync(
    path.join(repo, 'node_modules'),
    path.join(repoFixture.root, 'node_modules'),
    'junction'
  )
  repoFixture.write(
    'rust/crates/example/src/lib.rs',
    'fn record() { counter!("example_requests_total").increment(1); }\n'
  )
  repoFixture.write('docs/runbooks/observability-slo.md', '# Example SLO\n')

  repoFixture.write(rules, alert)
  repoFixture.run(script, 0, success)
  repoFixture.write(rules, alert.replace('example_requests_total', 'unrecorded_fixture_total'))
  repoFixture.run(
    script,
    1,
    /docker[/\\]orchestration-alerts\.yml:5: unrecorded_fixture_total is never recorded/
  )
  repoFixture.write(rules, alert)
  repoFixture.run(script, 0, success)
})

test('prop_contract_drift_workflow_npm_audits_enforce_the_native_high_threshold', () => {
  const npm = `npm() {
  case "$*" in
    "audit --json") printf '%s\\n' "$AUDIT_JSON"; return "$AUDIT_DEFAULT" ;;
    "audit --audit-level=moderate") return "$AUDIT_DEFAULT" ;;
    "audit --audit-level=high") return "$AUDIT_HIGH" ;;
    *) return 99 ;;
  esac
}`
  const rows = [
    ['clean', {}, 0, 0],
    ['moderate', { moderate: 1 }, 1, 0],
    ['high', { high: 1 }, 1, 1],
    ['critical', { critical: 1 }, 1, 1],
    ['npm error', { error: { code: 'EAUDIT' } }, 2, 2],
    ['registry failure', { error: { code: 'ENOTFOUND' } }, 1, 1],
  ]

  for (const file of ['ci.yml', 'security.yml']) {
    const workflow = parse(fs.readFileSync(path.join(repo, '.github/workflows', file), 'utf8'))
    const job = workflow.jobs['dependency-audit']
    assert.equal(job['continue-on-error'] ?? false, false, file)
    const steps = job.steps.filter(({ run }) => /\bnpm\s+audit\b/.test(run ?? ''))
    assert.ok(steps.length, `${file} has no npm audit steps`)
    for (const step of steps) {
      assert.equal(step['continue-on-error'] ?? false, false, `${file}: ${step.name}`)
    }
    const script = [npm, ...steps.map(({ run }) => `(\n${run}\n)`)].join('\n')

    for (const [label, input, defaultStatus, highStatus] of rows) {
      const report = input.error ? input : { metadata: { vulnerabilities: input } }
      const result = spawnSync('bash', ['--noprofile', '--norc', '-eo', 'pipefail', '-c', script], {
        encoding: 'utf8',
        env: {
          ...process.env,
          BASH_ENV: '',
          npm_config_offline: 'true',
          AUDIT_JSON: JSON.stringify(report),
          AUDIT_DEFAULT: String(defaultStatus),
          AUDIT_HIGH: String(highStatus),
        },
      })
      assert.ifError(result.error)
      assert.equal(result.signal, null)
      assert.equal(result.status, highStatus, `${file}: ${label}\n${result.stdout}${result.stderr}`)
    }
  }
})
