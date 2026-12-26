import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { describe, expect, it } from 'vitest'

const projectRoot = path.resolve(import.meta.dirname, '../../..')
const runtimeCheckScript = fs.readFileSync(
  path.join(projectRoot, 'scripts/check-selfhost-runtime.sh'),
  'utf8'
)
const beginnerAuditScript = fs.readFileSync(
  path.join(projectRoot, 'scripts/audit-beginner-selfhost.sh'),
  'utf8'
)

describe('self-host runtime check', () => {
  it('prop_contract_drift_selfhost_requires_work_runtime', () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), 'forge-selfhost-readiness-'))
    try {
      fs.writeFileSync(
        path.join(root, 'curl'),
        `#!/bin/bash
case "${'${!#}'}" in
  https://localhost) echo '<div id="root">';;
  https://localhost/health) echo '{"ok":true}';;
  https://localhost/api/health) echo '{"status":"'"$API_STATUS"'","checks":{"docker":'"$DOCKER_OK"'}}';;
  http://127.0.0.1:4010/health/ready) echo '{"ok":'"$ORCHESTRATOR_OK"',"workflowRuntime":"'"$WORKFLOW_STATUS"'"}';;
  http://127.0.0.1:8222/healthz) echo '{"status":"'"$NATS_STATUS"'"}';;
  *) exit 44;;
esac
`,
        { mode: 0o700 }
      )
      fs.writeFileSync(
        path.join(root, 'docker'),
        `#!/bin/bash
case "$*" in
  'inspect agentforge-temporal') exit 0;;
  'exec agentforge-temporal temporal operator cluster health --address temporal-internal:7233')
    [[ "$TEMPORAL_OK" == true ]];;
  *) exit 44;;
esac
`,
        { mode: 0o700 }
      )

      const healthy = {
        API_STATUS: 'ready',
        DOCKER_OK: 'true',
        ORCHESTRATOR_OK: 'true',
        WORKFLOW_STATUS: 'up',
        NATS_STATUS: 'ok',
        TEMPORAL_OK: 'true',
      }
      const api = 'Rust API /api/health through configured ingress'
      const orchestrator = 'Rust orchestrator workflow runtime'
      const nats = 'NATS messaging'
      const run = (overrides: Partial<typeof healthy>, failures: string[]) => {
        const result = spawnSync(
          'bash',
          [path.join(projectRoot, 'scripts/check-selfhost-runtime.sh'), '--domain', 'localhost'],
          {
            cwd: root,
            encoding: 'utf8',
            timeout: 5000,
            env: { PATH: `${root}:/usr/bin:/bin`, ENV_FILE: '/dev/null', ...healthy, ...overrides },
          }
        )
        if (result.error) throw result.error
        const failureLabels = [...result.stderr.matchAll(/FAIL: (.*?) -- /g)].map(
          ([, label]) => label
        )
        expect
          .soft(
            {
              status: result.status,
              success: result.stdout.includes('self-host runtime is reachable'),
              failures: failureLabels,
            },
            JSON.stringify(overrides)
          )
          .toEqual({ status: failures.length > 0 ? 1 : 0, success: !failures.length, failures })
      }

      for (let mask = 0; mask < 16; mask++) {
        const docker = Boolean(mask & 1)
        const orchestratorOk = Boolean(mask & 2)
        const workflowUp = Boolean(mask & 4)
        const natsOk = Boolean(mask & 8)
        const failures = []
        if (!docker) failures.push(api)
        if (!orchestratorOk || !workflowUp) failures.push(orchestrator)
        if (!natsOk) failures.push(nats)
        run(
          {
            DOCKER_OK: String(docker),
            ORCHESTRATOR_OK: String(orchestratorOk),
            WORKFLOW_STATUS: workflowUp ? 'up' : 'down',
            NATS_STATUS: natsOk ? 'ok' : 'error',
          },
          failures
        )
      }
      run({ API_STATUS: 'degraded' }, [api])
      run({ TEMPORAL_OK: 'false' }, ['Temporal cluster health'])
    } finally {
      fs.rmSync(root, { recursive: true, force: true })
    }
  })

  it('requires the container and internal work runtimes before reporting ready', () => {
    expect(runtimeCheckScript).toContain('"docker":true')
    expect(runtimeCheckScript).toContain('ORCHESTRATOR_PORT="${ORCHESTRATOR_PORT:-4010}"')
    expect(runtimeCheckScript).toContain('NATS_MONITOR_PORT="${NATS_MONITOR_PORT:-8222}"')
    expect(runtimeCheckScript).toContain('${ORCHESTRATOR_BASE_URL}/health/ready')
    expect(runtimeCheckScript).toContain('"workflowRuntime":"up"')
    expect(runtimeCheckScript).toContain('${NATS_MONITOR_URL}/healthz')
    expect(runtimeCheckScript).toContain(
      'wait_for_probe orchestrator "Rust orchestrator workflow runtime"'
    )
    expect(runtimeCheckScript).toContain('wait_for_probe nats "NATS messaging"')
  })

  it('can verify the public default ingress ports explicitly', () => {
    expect(runtimeCheckScript).toContain('--public-ingress')
    expect(runtimeCheckScript).toContain('Public HTTP :80 redirects to HTTPS')
    expect(runtimeCheckScript).toContain('Public HTTPS :443 has trusted TLS')
    expect(runtimeCheckScript).toContain('http://${DOMAIN}/')
    expect(runtimeCheckScript).toContain('https://${DOMAIN}/')
  })

  it('can bypass CDN DNS and verify the origin VPS directly', () => {
    expect(runtimeCheckScript).toContain('--origin-ip')
    expect(runtimeCheckScript).toContain('BEGINNER_ORIGIN_IP')
    expect(runtimeCheckScript).toContain('curl_body()')
    expect(runtimeCheckScript).toContain('--resolve "${DOMAIN}:${port}:${ORIGIN_IP}"')
    expect(runtimeCheckScript).toContain('--resolve "${DOMAIN}:80:${ORIGIN_IP}"')
    expect(runtimeCheckScript).toContain('--resolve "${DOMAIN}:443:${ORIGIN_IP}"')
    expect(runtimeCheckScript).toContain('Frontend shell through origin ingress')
    expect(runtimeCheckScript).toContain('Rust API /api/health through origin ingress')
  })

  it('uses the strict public ingress check for beginner live audits', () => {
    expect(beginnerAuditScript).toContain('--public-ingress')
    expect(beginnerAuditScript).toContain('BEGINNER_ORIGIN_IP')
    expect(beginnerAuditScript).toContain('trusted :443 TLS')
    expect(beginnerAuditScript).toContain('live origin ingress has :80 redirect')
  })
})
