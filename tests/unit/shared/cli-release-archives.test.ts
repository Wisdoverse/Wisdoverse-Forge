import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { describe, expect, it } from 'vitest'

const packager = path.resolve(import.meta.dirname, '../../../scripts/package-cli-release.py')
const targets = [
  ['linux', 'amd64', 'agentforge-v1.2.3-linux-x86_64.tar.gz'],
  ['linux', 'arm64', 'agentforge-v1.2.3-linux-arm64.tar.gz'],
  ['macos', 'amd64', 'agentforge-v1.2.3-macos-x86_64.tar.gz'],
  ['macos', 'arm64', 'agentforge-v1.2.3-macos-arm64.tar.gz'],
  ['windows', 'amd64', 'agentforge-v1.2.3-windows-x86_64.zip'],
] as const
const binaries = [
  { name: 'agentforge', bytes: Buffer.from([0x00, 0x43, 0x4c, 0x49]) },
  { name: 'agentforge-sidecar', bytes: Buffer.from([0x00, 0x53, 0x43, 0xff]) },
]

const inspectArchive = `
import json, stat, sys, tarfile, zipfile

if sys.argv[1].endswith('.zip'):
    with zipfile.ZipFile(sys.argv[1]) as archive:
        members = [dict(name=item.filename, regular=stat.S_ISREG(item.external_attr >> 16),
                        content=archive.read(item).hex()) for item in archive.infolist()]
else:
    with tarfile.open(sys.argv[1], 'r:gz') as archive:
        members = [dict(name=item.name, regular=item.isfile(), mode=item.mode,
                        content=archive.extractfile(item).read().hex() if item.isfile() else None)
                   for item in archive.getmembers()]
print(json.dumps(members))
`

describe.each(targets)('%s-%s', (osName, arch, archive) => {
  it('prop_parsing_bounds_cli_release_archives', () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), 'forge-cli-artifact-'))
    const binaryDir = path.join(root, 'input')
    const outputDir = path.join(root, 'output')
    const installDir = path.join(root, 'installed')
    const windows = osName === 'windows'
    const suffix = windows ? '.exe' : ''
    const target = `${osName}-${arch}`

    try {
      fs.mkdirSync(binaryDir)
      for (const { name, bytes } of binaries) {
        fs.writeFileSync(path.join(binaryDir, name + suffix), bytes)
      }
      const packaged = spawnSync(
        'python3',
        [
          packager,
          '--binary-dir',
          binaryDir,
          '--output-dir',
          outputDir,
          '--install-dir',
          installDir,
          '--os',
          osName,
          '--arch',
          arch,
          '--version',
          '1.2.3',
        ],
        { encoding: 'utf8', timeout: 5000 }
      )
      expect(packaged.error, target).toBeUndefined()
      expect(packaged.status, `${target}\n${packaged.stdout}\n${packaged.stderr}`).toBe(0)

      const rawNames = []
      for (const { name, bytes } of binaries) {
        const rawName = `${name}-${target}${suffix}`
        expect(fs.readFileSync(path.join(outputDir, rawName)), rawName).toEqual(bytes)
        rawNames.push(rawName)
      }
      expect(fs.readdirSync(outputDir).sort(), target).toEqual([...rawNames, archive].sort())

      const inspected = spawnSync(
        'python3',
        ['-c', inspectArchive, path.join(outputDir, archive)],
        {
          encoding: 'utf8',
          timeout: 5000,
        }
      )
      expect(inspected.error, archive).toBeUndefined()
      expect(inspected.status, inspected.stderr).toBe(0)
      expect(JSON.parse(inspected.stdout), archive).toEqual(
        binaries.map(({ name, bytes }) => ({
          name: name + suffix,
          regular: true,
          content: bytes.toString('hex'),
          ...(windows ? {} : { mode: 0o755 }),
        }))
      )

      expect(fs.readdirSync(installDir).sort(), target).toEqual(
        binaries.map(({ name }) => name + suffix).sort()
      )
      for (const { name, bytes } of binaries) {
        const installed = path.join(installDir, name + suffix)
        expect(fs.readFileSync(installed), installed).toEqual(bytes)
        if (!windows) {
          expect(fs.statSync(installed).mode & 0o7777, installed).toBe(0o755)
        }
      }
    } finally {
      fs.rmSync(root, { force: true, recursive: true })
    }
  })
})
