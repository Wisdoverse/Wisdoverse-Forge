import { describe, expect, it } from 'vitest'

import { AREAS, classifyPath, renderLedger } from '../../../scripts/size-ledger.mjs'

describe('size-ledger.mjs', () => {
  it.each([
    ['rust/crates/api/src/router.rs', 'Rust production'],
    ['rust/bins/server/src/main.rs', 'Rust production'],
    ['rust/crates/api/tests/routes.rs', 'Rust tests'],
    ['rust/crates/db/src/repo/agent_test.rs', 'Rust tests'],
    ['rust/crates/api/src/routes/tests.rs', 'Rust tests'],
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
})
