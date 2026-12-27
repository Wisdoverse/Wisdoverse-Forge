import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { it, expect } from 'vitest'

const projectRoot = path.resolve(import.meta.dirname, '../../..')
const issuer = 'NATS_CALLOUT_ISSUER_PUBLIC'
const xkey = 'NATS_CALLOUT_XKEY_PUBLIC'

it('prop_parsing_bounds_bootstrap_public_values', () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'forge-bootstrap-test-'))
  try {
    const bin = path.join(root, 'bin')
    fs.mkdirSync(bin)
    fs.symlinkSync(process.execPath, path.join(bin, 'node'))

    const commands = {
      docker: `case "$*" in
        'compose version'|compose*'--profile prod config -q'|run*'caddy validate --config /etc/caddy/Caddyfile --adapter caddyfile') exit 0 ;;
        *) exit 1 ;;
      esac`,
      nk: `case "$*" in
        '-gen account'|'-gen curve') printf '%s\\n' synthetic-fixture ;;
        '-inkey issuer.seed -pubout') printf 'issuer-%s\\n' "$PUBLIC_FIXTURE" ;;
        '-inkey xkey.seed -pubout') printf 'xkey-%s\\n' "$PUBLIC_FIXTURE" ;;
        *) exit 1 ;;
      esac`,
      openssl: "printf '%s\\n' synthetic-fixture",
      npm: 'exit 1',
      lsof: 'exit 1',
    }
    for (const [command, body] of Object.entries(commands)) {
      fs.writeFileSync(path.join(bin, command), `#!/bin/bash\n${body}\n`, { mode: 0o700 })
    }

    for (const profile of ['local', 'selfhost']) {
      const fixture = path.join(root, profile)
      fs.mkdirSync(fixture)
      const envFile = path.join(fixture, '.env')
      const example = path.join(fixture, '.env.example')
      const settings = ['NATS_SERVER_NAME=operator-owned', 'HTTPS_PORT=8443']
      fs.writeFileSync(
        example,
        [...settings, `${issuer}=template`, `${xkey}=template`, ''].join('\n')
      )

      function bootstrap(publicFixture: string) {
        const result = spawnSync(
          'bash',
          [path.join(projectRoot, 'scripts', `bootstrap-${profile}.sh`)],
          {
            cwd: fixture,
            encoding: 'utf8',
            env: {
              PATH: `${bin}:/usr/bin:/bin`,
              HOME: fixture,
              TMPDIR: fixture,
              ENV_FILE: envFile,
              ENV_EXAMPLE: example,
              PUBLIC_FIXTURE: publicFixture,
            },
            timeout: 20_000,
          }
        )
        if (result.error) throw result.error
        expect(result.status, `${profile}: ${result.stderr}`).toBe(0)
        return fs.readFileSync(envFile, 'utf8')
      }

      const initialized = bootstrap('fresh')
      expect(initialized.split('\n'), profile).toEqual(
        expect.arrayContaining([...settings, `${issuer}=issuer-fresh`, `${xkey}=xkey-fresh`])
      )

      fs.writeFileSync(envFile, initialized.replace(`${xkey}=xkey-fresh\n`, `${xkey}=\n`))
      const filled = bootstrap('refill')
      expect(filled, profile).toBe(
        initialized.replace(`${xkey}=xkey-fresh\n`, `${xkey}=xkey-refill\n`)
      )
      expect(bootstrap('rerun'), profile).toBe(filled)
    }
  } finally {
    fs.rmSync(root, { force: true, recursive: true })
  }
}, 120_000)
