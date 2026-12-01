import { execFileSync } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'

import { AREAS, classifyPath, renderLedger, runSizeLedger } from '../../../scripts/size-ledger.mjs'

let tempRoots: string[] = []

afterEach(() => {
  for (const root of tempRoots) fs.rmSync(root, { recursive: true, force: true })
  tempRoots = []
})

describe('size-ledger.mjs', () => {
  it.each([
    ['rust/crates/api/src/router.rs', 'Rust production'],
    ['rust/bins/server/src/main.rs', 'Rust production'],
    ['rust/crates/api/tests/routes.rs', 'Rust tests'],
    ['rust/crates/db/src/repo/agent_test.rs', 'Rust tests'],
    ['rust/crates/api/src/routes/tests.rs', 'Rust tests'],
    ['rust/crates/api/src/router_tests.rs', 'Rust tests'],
    ['rust/bins/sidecar/src/windows_runtime_tests.rs', 'Rust tests'],
    ['rust/crates/api/src/latest.rs', 'Rust production'],
    ['rust/crates/api/src/routes/tests/mod.rs', 'Rust tests'],
    ['src/app/main.tsx', 'src/app and shared production'],
    ['shared/types/protocol.ts', 'src/app and shared production'],
    ['tests/unit/shared/size-ledger.test.ts', 'TypeScript and JS tests'],
    ['src/app/features/chat/ChatView.test.tsx', 'TypeScript and JS tests'],
    ['scripts/__tests__/check-secret-scan.test.mjs', 'TypeScript and JS tests'],
    ['scripts/size-ledger.mjs', 'Scripts'],
    ['rust/scripts/legacy-nav-reconcile.sql', 'Scripts'],
    ['rust/crates/db/migrations/001_init.sql', 'SQL migrations'],
    ['shared/generated/platform/agent.ts', 'Generated'],
    ['package-lock.json', 'Lockfiles and vendored'],
    ['vscode-extension/package-lock.json', 'Lockfiles and vendored'],
    ['rust/Cargo.lock', 'Lockfiles and vendored'],
    ['rust/third_party/crate/src/lib.rs', 'Lockfiles and vendored'],
    ['docs/architecture/glossary.md', 'Docs'],
    ['CONTRIBUTING.md', 'Docs'],
    ['docker/compose.yml', 'Other'],
    ['rust/Cargo.toml', 'Other'],
  ])('classifies %s as %s', (file, area) => {
    expect(classifyPath(file)).toBe(area)
  })

  it('only returns known areas', () => {
    expect(AREAS).toContain(classifyPath('anything/else.txt'))
  })

  it('renders totals and percentages', () => {
    const table = renderLedger(
      [
        { file: 'src/app/a.ts', lines: 30 },
        { file: 'tests/a.test.ts', lines: 10 },
      ],
      'Size ledger at abc1234'
    )
    expect(table).toContain('Size ledger at abc1234')
    expect(table).toContain('| src/app and shared production | 1 | 30 | 75.0% |')
    expect(table).toContain('| TypeScript and JS tests | 1 | 10 | 25.0% |')
    expect(table).toContain('| **Total** | **2** | **40** | **100.0%** |')
  })

  it.skipIf(process.platform === 'win32')(
    'counts a symlink as zero lines instead of counting its target twice',
    () => {
      const root = fs.mkdtempSync(path.join(os.tmpdir(), 'size-ledger-'))
      tempRoots.push(root)
      fs.writeFileSync(path.join(root, 'AGENTS.md'), 'one\ntwo\nthree\n')
      fs.symlinkSync('AGENTS.md', path.join(root, 'CLAUDE.md'))
      const git = (...args: string[]) => execFileSync('git', args, { cwd: root, stdio: 'ignore' })
      git('init', '-q')
      git('add', '.')
      git('-c', 'user.name=test', '-c', 'user.email=test@example.com', 'commit', '-qm', 'init')

      let text = ''
      runSizeLedger({ cwd: root, stdout: { write: (chunk: string) => (text += chunk) } })
      expect(text).toContain('| Docs | 2 | 3 | 100.0% |')
    }
  )
})
