import { spawnSync } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { expect, it } from 'vitest'

const root = fileURLToPath(new URL('../..', import.meta.url))
const credentials = 'backup-fixture-password'
const sources = [
  {
    service: 'db',
    role: 'agentforge',
    db: 'agentforge',
    rows: [
      [101, 0, 'org-a'],
      [102, 0, 'org-b'],
    ],
  },
  {
    service: 'orchestrator-db',
    role: 'orchestrator',
    db: 'orchestrator',
    rows: [
      [201, 101, 'flow-a'],
      [202, 102, 'flow-b'],
    ],
  },
  {
    service: 'db',
    role: 'agentforge',
    db: 'temporal',
    rows: [
      [301, 201, 'run-a'],
      [302, 202, 'run-b'],
    ],
  },
  {
    service: 'db',
    role: 'agentforge',
    db: 'temporal_visibility',
    rows: [
      [401, 301, 'open'],
      [402, 302, 'closed'],
    ],
  },
]
type Source = (typeof sources)[number]

interface BackupModel {
  services: Record<string, { image: string; entrypoint: string; command: string[] }>
}

function docker(...args: string[]) {
  const result = spawnSync('docker', args, {
    cwd: root,
    encoding: 'utf8',
    env: { PATH: process.env.PATH, DOCKER_HOST: 'unix:///var/run/docker.sock' },
    timeout: 90_000,
  })
  if (result.error) throw result.error
  return result
}

function output(result: ReturnType<typeof docker>) {
  expect(result.status, result.stderr).toBe(0)
  return result.stdout.trim()
}

function postgres(image: string, role: string, database: string) {
  return {
    image,
    environment: {
      POSTGRES_USER: role,
      POSTGRES_PASSWORD: credentials,
      POSTGRES_DB: database,
      PGDATA: '/var/lib/postgresql/backup-fixture',
    },
    tmpfs: ['/var/lib/postgresql'],
    healthcheck: {
      test: ['CMD', 'pg_isready', '-h', '127.0.0.1', '-U', role, '-d', database],
      interval: '1s',
      timeout: '3s',
      retries: 45,
    },
  }
}

function restoreCommand() {
  const guide = fs.readFileSync(path.join(root, 'docs/guides/disaster-recovery.md'), 'utf8')
  const phase = guide.split('echo "== Phase 2: restore into fresh *_restore databases"')[1]
  const command = phase?.match(/--entrypoint sh backup -ec '([\s\S]+?)'\n/)?.[1]
  if (!command)
    throw new Error('Find the phase 2 backup-container restore command in the recovery guide')
  return command
}

it('prop_concurrency_timing_backup_publishes_only_complete_restorable_sets', () => {
  const restore = restoreCommand()
  const project = `forge-backup-it-${randomUUID()}`
  const temp = fs.mkdtempSync(path.join(root, '.backup-restore-'))
  const backupDir = path.join(temp, 'backups')
  const fixture = path.join(temp, 'compose.json')
  const compose = (...args: string[]) =>
    docker('compose', '--env-file', '/dev/null', '-p', project, '-f', fixture, ...args)
  const sql = (source: Source, database: string, statement: string) =>
    output(
      compose(
        'exec',
        '-T',
        source.service,
        'psql',
        '-X',
        '-qAt',
        '-v',
        'ON_ERROR_STOP=1',
        '-U',
        source.role,
        '-d',
        database,
        '-c',
        statement
      )
    )
  const runBackup = (...args: string[]) => compose('run', '--rm', '--no-deps', '-T', ...args)
  const entries = () =>
    fs
      .readdirSync(backupDir)
      .filter((entry) => entry !== '.backup.lock')
      .sort()

  try {
    const model = JSON.parse(
      output(
        docker(
          'compose',
          '--env-file',
          '/dev/null',
          '-p',
          project,
          '-f',
          'docker/compose.yml',
          '--profile',
          'backup',
          '--profile',
          'prod',
          'config',
          '--no-interpolate',
          '--format',
          'json'
        )
      )
    ) as BackupModel
    const { image, entrypoint, command } = model.services.backup
    fs.mkdirSync(backupDir)
    fs.writeFileSync(
      fixture,
      JSON.stringify({
        services: {
          db: postgres(model.services.db.image, 'agentforge', 'agentforge'),
          'orchestrator-db': postgres(
            model.services['orchestrator-db'].image,
            'orchestrator',
            'orchestrator'
          ),
          backup: {
            image,
            entrypoint,
            command,
            environment: {
              POSTGRES_USER: 'agentforge',
              POSTGRES_PASSWORD: credentials,
              POSTGRES_HOST: 'db',
              POSTGRES_DB: 'agentforge',
              ORCHESTRATOR_DB_PASSWORD: credentials,
            },
            volumes: [{ type: 'bind', source: backupDir, target: '/backups' }],
          },
        },
        networks: {
          default: { internal: true },
        },
      })
    )
    output(compose('up', '-d', '--wait', '--wait-timeout', '60', 'db', 'orchestrator-db'))
    expect(sql(sources[0], 'agentforge', 'SHOW server_version_num')).toMatch(/^18[0-9]{4}$/)
    expect(sql(sources[1], 'orchestrator', 'SHOW server_version_num')).toMatch(/^16[0-9]{4}$/)
    const seed = (source: Source) => {
      const values = source.rows
        .map(([id, reference, data]) => `(${id},${reference},'${data}')`)
        .join(',')
      sql(
        source,
        source.db,
        `CREATE TABLE backup_fixture (id integer PRIMARY KEY, reference_id integer NOT NULL, data text NOT NULL);
        INSERT INTO backup_fixture VALUES ${values}`
      )
    }
    sql(sources[2], 'postgres', 'CREATE DATABASE temporal')
    for (const source of sources.slice(0, -1)) seed(source)

    const old = 'agentforge_20000101_000000.dump'
    const sentinel = path.join(backupDir, old)
    fs.writeFileSync(sentinel, 'previous fixture set')
    const oldMtime = new Date('2000-01-01T00:00:00.000Z')
    fs.utimesSync(sentinel, oldMtime, oldMtime)
    const failed = runBackup('-e', 'BACKUP_ONCE=1', 'backup')
    expect(failed.status, failed.stderr).toBe(1)
    expect(failed.stderr).toContain('database "temporal_visibility" does not exist')
    expect(entries()).toEqual([old])
    expect(fs.readFileSync(sentinel, 'utf8')).toBe('previous fixture set')

    const visibility = sources[3]
    sql(visibility, 'postgres', 'CREATE DATABASE temporal_visibility')
    seed(visibility)
    const finished = output(runBackup('-e', 'BACKUP_ONCE=1', 'backup'))
    const stamp = finished.match(/backup complete: (\d{8}_\d{6})\b/)?.[1]
    expect(stamp, finished).toBeDefined()
    const archiveNames = sources.map(({ db }) => `${db}_${stamp}.dump`).sort()
    expect(entries()).toEqual(archiveNames)
    for (const name of archiveNames) {
      expect(fs.statSync(path.join(backupDir, name)).size, name).toBeGreaterThan(0)
    }

    for (const source of sources) sql(source, 'postgres', `CREATE DATABASE ${source.db}_restore`)
    output(runBackup('-e', `BACKUP_SET=${stamp}`, '--entrypoint', 'sh', 'backup', '-ec', restore))
    const rowsSql = 'SELECT id, reference_id, data FROM backup_fixture ORDER BY id'
    for (const source of sources) {
      const expected = source.rows.map((row) => row.join('|')).join('\n')
      expect(sql(source, `${source.db}_restore`, rowsSql), source.db).toBe(expected)
      expect(sql(source, source.db, rowsSql), source.db).toBe(expected)
    }
  } finally {
    try {
      if (fs.existsSync(fixture)) {
        output(compose('down', '--volumes', '--remove-orphans'))
        const label = `label=com.docker.compose.project=${project}`
        expect(output(docker('ps', '-aq', '--filter', label))).toBe('')
        for (const kind of ['network', 'volume']) {
          expect(output(docker(kind, 'ls', '-q', '--filter', label))).toBe('')
        }
      }
    } finally {
      fs.rmSync(temp, { recursive: true, force: true })
    }
  }
}, 180_000)
