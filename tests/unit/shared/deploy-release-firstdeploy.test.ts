// Round 10 review: the first-live-deploy sequence through the REAL executor and engine, with a
// stand-in `docker` that models the daemon (containers, images, volumes, tags), Compose (merges
// the -f files, `up`, `run --migrate-only`) and psql (the tool's fixed SQL statements against an
// in-file catalog of databases, OIDs, connection flags and migration ledgers). Health endpoints
// are real HTTP servers on 127.0.0.1. The legacy baseline publishes its ports without a host
// address, as the hand-deployed live stack does; the target publishes on 127.0.0.1 elsewhere.
import { createHash } from 'node:crypto'
import fs from 'node:fs'
import http from 'node:http'
import os from 'node:os'
import path from 'node:path'
import { afterAll, beforeAll, describe, expect, it } from 'vitest'
import { loadConfig } from '../../../scripts/deploy-release.mjs'
import { createExecutor } from '../../../scripts/lib/deploy-release/effects.js'
import { EXIT, baseline, deploy } from '../../../scripts/lib/deploy-release/engine.js'

const REV = 'abcdef0123456789abcdef0123456789abcdef01'
const P = 'fd'
let tmp = ''
const p = (...parts: string[]) => path.join(tmp, ...parts)
const id = (c: string) => `sha256:${c.repeat(64)}`

const STUB = String.raw`#!/usr/bin/env node
const fs = require('fs')
const path = require('path')
const here = path.dirname(fs.realpathSync(process.argv[1]))
const file = path.join(here, 'world.json')
const w = JSON.parse(fs.readFileSync(file, 'utf8'))
const save = () => fs.writeFileSync(file, JSON.stringify(w))
const argv = process.argv.slice(2)
fs.appendFileSync(path.join(here, 'calls.log'), argv.join(' ') + '\n')
const exit = (code, out = '', err = '') => { process.stdout.write(out); process.stderr.write(err); process.exit(code) }
const files = () => argv.filter((a, i) => argv[i - 1] === '-f')
const merge = (a, b) => {
  if (Array.isArray(a) || Array.isArray(b) || typeof a !== 'object' || typeof b !== 'object' || !a || !b) return b ?? a
  const out = { ...a }
  for (const [k, v] of Object.entries(b)) out[k] = merge(a[k], v)
  return out
}
const render = () => {
  let r = {}
  for (const f of files()) r = merge(r, JSON.parse(fs.readFileSync(f, 'utf8').split('\${VERSION}').join(process.env.VERSION ?? '')))
  return { name: argv[argv.indexOf('--project-name') + 1], ...r }
}
const container = (rendered, svcKey, svc, running) => ({
  Id: svc.container_name + '-id',
  Name: '/' + svc.container_name,
  Created: '2026-11-30T00:00:00Z',
  Config: {
    Labels: { 'com.docker.compose.project': rendered.name, 'com.docker.compose.service': svcKey },
    Env: Object.entries(svc.environment ?? {}).map(([k, v]) => k + '=' + v),
    Healthcheck: svc.healthcheck ? { Test: svc.healthcheck.test } : undefined,
  },
  Image: w.images[svc.image]?.id,
  State: { Running: running },
  Mounts: (svc.volumes ?? []).map((v) => ({
    Type: v.type,
    Name: v.type === 'volume' ? rendered.volumes?.[v.source]?.name ?? v.source : '',
    Source: v.type === 'bind' ? v.source : '/var/lib/docker/volumes/x',
    Destination: v.target,
    RW: !v.read_only,
  })),
  NetworkSettings: { Networks: Object.fromEntries(Object.keys(svc.networks ?? {}).map((k) => [rendered.networks?.[k]?.name ?? k, {}])) },
  HostConfig: { PortBindings: Object.fromEntries((svc.ports ?? []).map((x) => [x.target + '/tcp', [{ HostIp: x.host_ip ?? '', HostPort: String(x.published) }]])) },
})
const deployed = () => (w.stack ? JSON.parse(fs.readFileSync(w.stack.config, 'utf8')) : null)
const byName = (name) => {
  const r = deployed()
  for (const [k, s] of Object.entries(r?.services ?? {})) if (s.container_name === name || s.container_name + '-id' === name) return container(r, k, s, w.stack.running)
  return null
}
const sql = (script) => {
  const out = []
  let cur = process.env.PGDATABASE
  const names = (line) => [...(/array\[(.*)\]::text\[\]/.exec(line)?.[1] ?? '').matchAll(/'([^']*)'/g)].map((m) => m[1])
  for (const line of script.split('\n').map((l) => l.trim()).filter(Boolean)) {
    let m
    if ((m = /^\\c "(.+)"$/.exec(line))) cur = m[1]
    else if (line.includes('jsonb_object_agg(d.datname')) {
      out.push(JSON.stringify(Object.fromEntries(names(line).filter((n) => w.dbs[n]).map((n) => [n, { oid: w.dbs[n].oid, allowConnections: w.dbs[n].allow, ownedByRole: true, ownerCreatedb: true, defaultAcl: true, connLimit: -1, defaultTablespace: true, settings: 0, slots: 0, subscriptions: 0 }]))))
    } else if (line.includes('jsonb_object_agg(datname')) {
      if ((m = /^CREATE DATABASE "(.+)" TEMPLATE "(.+)";/.exec(line))) {
        w.dbs[m[1]] = { ...JSON.parse(JSON.stringify(w.dbs[m[2]])), oid: w.nextOid++ }
      }
      out.push(JSON.stringify(Object.fromEntries(names(line).filter((n) => w.dbs[n]).map((n) => [n, { oid: w.dbs[n].oid, allowConnections: w.dbs[n].allow }]))))
    } else if ((m = /^CREATE DATABASE "(.+)" TEMPLATE "(.+)";$/.exec(line))) {
      w.dbs[m[1]] = { ...JSON.parse(JSON.stringify(w.dbs[m[2]])), oid: w.nextOid++ }
    } else if (line === 'select count(*) from pg_publication;') out.push('0')
    else if (line.includes('_sqlx_migrations')) out.push(JSON.stringify(w.dbs[cur].ledger ?? []))
    else if ((m = /^ALTER DATABASE "(.+)" WITH ALLOW_CONNECTIONS (true|false)$/.exec(line))) w.dbs[m[1]].allow = m[2] === 'true'
    else if (line.includes('pg_terminate_backend')) out.push('0')
    else if ((m = /^ALTER DATABASE "(.+)" RENAME TO "(.+)"$/.exec(line))) { w.dbs[m[2]] = w.dbs[m[1]]; delete w.dbs[m[1]] }
    else if ((m = /^DROP DATABASE IF EXISTS "(.+)"$/.exec(line))) delete w.dbs[m[1]]
    else if (line.includes('jsonb_agg(datname)')) out.push(JSON.stringify(Object.keys(w.dbs)))
    else exit(3, '', 'stand-in psql: unknown statement ' + line + '\n')
  }
  save()
  exit(0, out.map((l) => l + '\n').join(''))
}
const [cmd, sub] = argv
if (cmd === 'compose') {
  if (argv.includes('config')) exit(0, JSON.stringify(render()))
  if (argv.includes('up')) { w.stack = { config: files()[0], running: true }; save(); exit(0) }
  if (argv.includes('--migrate-only')) {
    for (const [db, rows] of Object.entries(w.migrateTo)) w.dbs[db].ledger = rows
    save()
    exit(0)
  }
}
if (cmd === 'inspect') { const c = byName(argv[1]); exit(c ? 0 : 1, c ? JSON.stringify([c]) : '', c ? '' : 'Error: No such object\n') }
if (cmd === 'ps') exit(0, argv.some((a) => a.startsWith('label=com.docker.compose.project=')) && w.stack?.running ? Object.values(deployed().services).map((s) => s.container_name + '-id').join('\n') + '\n' : '')
if (cmd === 'stop') { w.stack.running = false; save(); exit(0) }
if (cmd === 'rm') exit(0)
if (cmd === 'tag') { w.images[argv[2]] = { ...Object.values(w.images).find((i) => i.id === argv[1]) }; save(); exit(0) }
if (cmd === 'image' && sub === 'inspect') {
  const ref = argv[argv.length - 1]
  const img = w.images[ref] ?? Object.values(w.images).find((i) => i.id === ref)
  if (!img) exit(1, '', 'Error: No such image: ' + ref + '\n')
  const format = argv.includes('--format') ? argv[argv.indexOf('--format') + 1] : null
  exit(0, format === '{{json .Config.Labels}}' ? JSON.stringify(img.labels ?? {}) + '\n' : img.id + '\n')
}
if (cmd === 'volume' && sub === 'inspect') {
  const name = argv[argv.length - 1]
  exit(w.volumes.includes(name) ? 0 : 1, w.volumes.includes(name) ? '{"Driver":"local"}\n' : '', w.volumes.includes(name) ? '' : 'Error: No such volume: ' + name + '\n')
}
if (cmd === 'run' && argv.includes('-d')) exit(0, 'sqlid\n')
if (cmd === 'run') {
  const tarAt = argv.indexOf('-cf')
  if (tarAt > 0) {
    const out = argv.find((a, i) => argv[i - 1] === '-v' && a.endsWith(':/out')).replace(/:\/out$/, '')
    fs.writeFileSync(path.join(out, path.basename(argv[tarAt + 1])), 'tar of ' + argv[argv.indexOf('-v') + 1])
  }
  exit(0)
}
if (cmd === 'exec') {
  if (argv.includes('psql')) sql(fs.readFileSync(0, 'utf8'))
  if (argv.includes('temporal')) exit(0, 'SERVING\n')
}
exit(0)
`

// The four databases of the env file below; API and orchestrator carry migration ledgers.
const migration = (dir: string, name: string) => {
  const content = `-- ${name}\n`
  fs.mkdirSync(dir, { recursive: true })
  fs.writeFileSync(path.join(dir, name), content)
  return {
    version: Number(name.split('_')[0]),
    checksum: createHash('sha384').update(content).digest('hex'),
    success: true,
  }
}

function servers(webRoot: () => string) {
  const contract = {
    EVENTS: [],
    CREDENTIALS: [],
    ORCHESTRATION_ASSIGNMENTS: [],
    ORCHESTRATION_RESULTS: ['orchestration-result-handler'],
  }
  const answer = (url = '') => {
    if (url.startsWith('/api/health'))
      return {
        ok: true,
        status: 'ready',
        checks: { database: true, nats: true, docker: true, redis: true },
      }
    if (url.startsWith('/health/ready')) return { ok: true }
    if (url.startsWith('/healthz')) return { status: 'ok' }
    if (url.startsWith('/jsz')) {
      return {
        account_details: [
          {
            name: 'AGENTFORGE',
            stream_detail: Object.entries(contract).map(([name, cs]) => ({
              name,
              consumer_detail: cs.map((n) => ({ name: n })),
            })),
          },
        ],
      }
    }
    return { ok: true, workflowRuntime: 'up' }
  }
  const hits: Record<string, number> = {}
  const up = { new: false }
  const listen = (label: 'old' | 'new' | 'web') =>
    new Promise<number>((resolve, reject) => {
      const s = http.createServer((req, res) => {
        // Synchronous fake Docker calls can outlive idle keep-alives.
        res.setHeader('connection', 'close')
        hits[label] = (hits[label] ?? 0) + 1
        if (label === 'web') {
          res.end(fs.readFileSync(path.join(webRoot(), 'index.html')))
          return
        }
        res.setHeader('content-type', 'application/json')
        res.end(JSON.stringify(answer(req.url)))
      })
      if (label === 'new') {
        s.on('connection', (socket) => {
          if (!up.new) socket.destroy()
        })
      }
      s.once('error', reject)
      s.listen(0, '127.0.0.1', () => {
        s.off('error', reject)
        open.push(s)
        resolve((s.address() as { port: number }).port)
      })
    })
  return { listen, hits, up }
}

function compose(published: number, hostIp?: string, extraServerVolumes: object[] = []) {
  const port = (target: number) => ({
    target,
    published: String(published),
    protocol: 'tcp',
    ...(hostIp ? { host_ip: hostIp } : {}),
  })
  const svc = (name: string, image: string, extra: object) => ({
    container_name: `${P}-${name}`,
    image,
    environment: { LOG_LEVEL: 'info' },
    networks: { default: {} },
    healthcheck: { test: ['CMD', 'true'] },
    ...extra,
  })
  return {
    services: {
      'agentforge-server': svc('server', 'agentforge-server:${VERSION}', {
        ports: [port(4003)],
        volumes: [
          { type: 'volume', source: 'agentforge-uploads', target: '/var/lib/agentforge/uploads' },
          ...extraServerVolumes,
        ],
      }),
      orchestrator: svc('orchestrator', 'agentforge-orchestrator:${VERSION}', {
        ports: [port(4010)],
      }),
      nats: svc('nats', 'nats:2', {
        ports: [port(8222)],
        volumes: [{ type: 'volume', source: 'nats-data', target: '/data' }],
      }),
      'temporal-ext': svc('temporal', 'temporal:1', {}),
    },
    volumes: {
      'agentforge-uploads': { name: `${P}_agentforge-uploads` },
      'nats-data': { name: `${P}_nats-data` },
      'agentforge-compliance': { name: `${P}_agentforge-compliance` },
    },
    networks: { default: { name: `${P}_default` } },
  }
}
const COMPLIANCE = [
  { type: 'volume', source: 'agentforge-compliance', target: '/var/lib/agentforge/compliance' },
]

let oldPort = 0
let newPort = 0
let webPort = 0
const open: http.Server[] = []
let srv: ReturnType<typeof servers>

beforeAll(async () => {
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'forge-first-deploy-'))
  srv = servers(() => p('www'))
  oldPort = await srv.listen('old')
  newPort = await srv.listen('new')
  webPort = await srv.listen('web')
})
afterAll(() => {
  open.forEach((s) => s.close())
  fs.rmSync(tmp, { recursive: true, force: true })
})

const state = () => JSON.parse(fs.readFileSync(p('private/state.json'), 'utf8'))
function stage() {
  fs.mkdirSync(p('private/staged'), { recursive: true, mode: 0o700 })
  fs.writeFileSync(
    p('private/staged/deploy.env'),
    [
      `COMPOSE_PROJECT_NAME=${P}`,
      `CONTAINER_NAME_PREFIX=${P}`,
      'DATABASE_URL=postgres://api:fd-secret-1@db.internal:5432/forge',
      'ORCHESTRATOR_DATABASE_URL=postgres://orch:fd-secret-2@db.internal:5432/forge_orch',
      'DB_HOST=db.internal',
      'DB_PORT=5432',
      'TEMPORAL_DB_USER=temporal_fd',
      'TEMPORAL_DB_PASSWORD=fd-secret-3',
      'TEMPORAL_DB_NAME=temporal_fd',
      'EXTERNAL_NETWORK=fd-ext',
      'CONTAINER_NETWORK=fd-agents',
      `WEBROOT=${p('www')}`,
      `DEPLOY_LOCK_DIR=${p('lock')}`,
      `AGENTFORGE_WORKSPACE_ROOT=${p('workspaces')}`,
      `OAUTH_MOUNT_DIR=${p('oauth')}`,
      `APP_URL=http://127.0.0.1:${webPort}`,
      'BIND_ADDRESS=127.0.0.1',
      'AGENTFORGE_PORT=14003',
      'ORCHESTRATOR_PORT=14010',
      'NATS_PORT=14222',
      'NATS_MONITOR_PORT=18222',
      'TEMPORAL_PORT=17233',
      'TEMPORAL_UI_PORT=18233',
      `VERSION=${REV}`,
    ].join('\n') + '\n',
    { mode: 0o600 }
  )
  fs.writeFileSync(p('private/staged/runner'), `${REV}\n`)
  fs.writeFileSync(p('private/staged/runner-image'), `${id('9')}\n`)
}
function ctx(simulate = false) {
  Object.assign(process.env, {
    FORGE_RELEASE_ROOT: p('release'),
    FORGE_PRIVATE_ROOT: p('private'),
    FORGE_RUNNER_IMAGE: id('9'),
  })
  if (simulate) {
    process.env.SIMULATE_VERIFY_FAILURE = '1'
  } else {
    delete process.env.SIMULATE_VERIFY_FAILURE
  }
  const cfg = loadConfig('deploy', ['--revision', REV])
  const log: string[] = []
  return {
    log,
    c: {
      config: cfg,
      exec: createExecutor(cfg, (m: string) => log.push(m)),
      log: (m: string) => log.push(m),
    },
  }
}
const world = () => JSON.parse(fs.readFileSync(p('bin/world.json'), 'utf8'))

describe('first live deploy through the real executor (legacy, address-less baseline)', () => {
  it('baseline refused, reconciled, accepted; first deploy rolls back to the old bindings; then deploys', async () => {
    for (const d of ['bin', 'lock', 'www', 'workspaces', 'oauth', 'release/tmp', 'private']) {
      fs.mkdirSync(p(d), { recursive: true })
    }
    fs.writeFileSync(p('www/index.html'), '<p>baseline</p>')
    // Target release tree: compose files (JSON is valid YAML), migrations, frontend bytes.
    const rel = p('release/releases', REV)
    fs.mkdirSync(path.join(rel, 'docker'), { recursive: true })
    fs.writeFileSync(
      path.join(rel, 'docker/compose.yml'),
      JSON.stringify(compose(newPort, '127.0.0.1', COMPLIANCE))
    )
    fs.writeFileSync(path.join(rel, 'docker/compose.external.yml'), '{}')
    const api = path.join(rel, 'rust/crates/db/migrations')
    const orch = path.join(rel, 'rust/crates/orchestrator/migrations')
    const apiRows = ['001_a.sql', '002_b.sql', '003_c.sql'].map((n) => migration(api, n))
    const orchRows = ['001_x.sql', '002_y.sql'].map((n) => migration(orch, n))
    fs.mkdirSync(p('release/frontend', REV), { recursive: true })
    fs.writeFileSync(p('release/frontend', REV, 'index.html'), '<p>target</p>')
    // The hand-deployed stack: it was started with an override (lost since) that added a volume.
    const live = {
      name: P,
      ...JSON.parse(
        JSON.stringify(compose(oldPort, undefined, COMPLIANCE))
          .split('${VERSION}')
          .join('0.1.15')
      ),
    }
    fs.writeFileSync(p('bin/live.json'), JSON.stringify(live))
    const db = (oid: number, ledger: unknown[] | null) => ({
      oid,
      allow: true,
      ...(ledger ? { ledger } : {}),
    })
    fs.writeFileSync(
      p('bin/world.json'),
      JSON.stringify({
        stack: { config: p('bin/live.json'), running: true },
        images: {
          'agentforge-server:0.1.15': { id: id('a') },
          'agentforge-orchestrator:0.1.15': { id: id('b') },
          'nats:2': { id: id('c') },
          'temporal:1': { id: id('d') },
          [`agentforge-server:${REV}`]: {
            id: id('e'),
            labels: { 'org.opencontainers.image.revision': REV },
          },
          [`agentforge-orchestrator:${REV}`]: {
            id: id('f'),
            labels: { 'org.opencontainers.image.revision': REV },
          },
          'postgres:18-alpine': { id: id('7') },
        },
        volumes: [`${P}_agentforge-uploads`, `${P}_nats-data`, `${P}_agentforge-compliance`],
        dbs: {
          forge: db(100, apiRows.slice(0, 2)),
          forge_orch: db(101, orchRows.slice(0, 1)),
          temporal_fd: db(102, null),
          temporal_fd_visibility: db(103, null),
        },
        migrateTo: { forge: apiRows, forge_orch: orchRows },
        nextOid: 200,
      })
    )
    fs.writeFileSync(p('bin/docker'), STUB, { mode: 0o755 })
    const savedPath = process.env.PATH
    const savedEnv = { ...process.env }
    process.env.PATH = `${p('bin')}:${savedPath}`
    try {
      // The baseline scratch copy, made from the source the stack was built from (no override).
      const base = p('release/releases/baseline/docker')
      fs.mkdirSync(base, { recursive: true })
      fs.writeFileSync(path.join(base, 'compose.yml'), JSON.stringify(compose(oldPort)))
      fs.writeFileSync(path.join(base, 'compose.external.yml'), '{}')

      // (a) baseline: the live server carries a volume the scratch files do not declare.
      stage()
      let run = ctx()
      expect(await baseline(run.c)).toBe(EXIT.PREFLIGHT_REFUSED)
      expect(run.log.join('\n')).toMatch(
        /refused: agentforge-server: mounts: .*running has volume fd_agentforge-compliance \/var\/lib\/agentforge\/compliance rw that the rendering lacks/
      )
      expect(fs.existsSync(p('private/state.json'))).toBe(false)
      expect(fs.existsSync(p('private/staged/deploy.env'))).toBe(true)

      // (b) the operator merges the lost override into the scratch compose.yml and re-runs it.
      fs.writeFileSync(
        path.join(base, 'compose.yml'),
        JSON.stringify(compose(oldPort, undefined, COMPLIANCE))
      )
      run = ctx()
      expect(await baseline(run.c), run.log.join('\n')).toBe(EXIT.OK)
      expect(state().current).toBe('baseline')
      expect(state().attempt).toBeNull()
      expect(state().records.baseline.images['agentforge-server']).toBe(id('a'))

      // (c) the first deploy of the target, with a forced verify failure. The target's own
      // listener drops connections on 127.0.0.1:newPort. Rollback must verify the old
      // release on its address-less bindings (probed on 127.0.0.1:oldPort).
      stage()
      const before = srv.hits.old ?? 0
      run = ctx(true)
      expect(await deploy(run.c), run.log.join('\n')).toBe(EXIT.ROLLED_BACK)
      const rolled = state()
      expect(rolled.current).toBe('baseline')
      expect(rolled.attempt.phase).toBe('rolled_back')
      expect(rolled.attempt.createdVolumes).toEqual([])
      expect(rolled.attempt.sqlHelperImage).toBe(id('7'))
      expect(rolled.attempt.swaps.length).toBeGreaterThan(0)
      expect(run.log.join('\n')).toMatch(
        /SIMULATE_VERIFY_FAILURE is set: forcing the rollback path/
      )
      expect(run.log.join('\n')).toMatch(/backend verification: all checks passed/)
      expect(srv.hits.old - before).toBeGreaterThanOrEqual(12) // preflight + rollback probes
      expect(srv.hits.new ?? 0).toBe(0)
      const w1 = world()
      // The snapshot (pre-migration copy) holds the name again; the migrated copy is kept aside.
      const apiDb = rolled.attempt.snapshot.databases.find((d: { key: string }) => d.key === 'api')
      expect(w1.dbs.forge.oid).toBe(apiDb.snapshotOid)
      expect(w1.dbs[apiDb.failed].ledger).toHaveLength(3)
      expect(w1.dbs.forge.ledger).toHaveLength(2)
      expect(w1.stack.config).toBe(p('private/configs/baseline.json'))
      expect(fs.readFileSync(p('www/index.html'), 'utf8')).toBe('<p>baseline</p>')

      // (d) the target's endpoints are up now: the deploy succeeds and verifies on 127.0.0.1:newPort.
      srv.up.new = true
      stage()
      run = ctx()
      expect(await deploy(run.c), run.log.join('\n')).toBe(EXIT.OK)
      const done = state()
      expect(done.attempt.phase).toBe('done')
      expect(done.current).toBe(done.attempt.target)
      expect(done.previous).toBe('baseline')
      expect(srv.hits.new).toBeGreaterThan(0)
      const w2 = world()
      expect(w2.dbs.forge.ledger).toHaveLength(3)
      expect(w2.dbs.forge_orch.ledger).toHaveLength(2)
      expect(fs.readFileSync(p('www/index.html'), 'utf8')).toBe('<p>target</p>')
    } finally {
      process.env = savedEnv
      process.env.PATH = savedPath
    }
  }, 120_000)
})
