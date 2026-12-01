import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..')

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
