import { describe, expect, it } from 'vitest'
import { checkLedger, hasPropertyTest } from '../../../scripts/fix-ledger.mjs'

const A = 'a'.repeat(40)
const B = 'b'.repeat(40)
const C = 'c'.repeat(40)
const commits = [
  { sha: A, subject: 'fix(api): reject bad input (#1)' },
  { sha: B, subject: 'feat: something new' },
]
type Ledger = {
  cutoff: string
  classes: object
  fixes: Record<string, unknown>
  curated?: { sha: string; reason: string }[]
}
const base = (): Ledger => ({
  cutoff: A,
  classes: { 'parsing-bounds': 'x' },
  fixes: { [A]: { class: 'parsing-bounds', property: null } },
})
const run = (ledger: Ledger, found = true) =>
  checkLedger({ ledger, commits, propertyExists: () => found })

describe('fix ledger check', () => {
  it('passes a valid ledger', () => {
    expect(run(base())).toEqual([])
  })

  it('reports a fix commit with no entry', () => {
    const l = base()
    l.fixes = { [C]: { class: 'parsing-bounds', property: null } }
    expect(run(l)).toContainEqual(expect.stringContaining('missing entry'))
  })

  it('fails an empty ledger', () => {
    expect(run({ ...base(), fixes: {} })).toContainEqual('ledger has no entries')
  })

  it('reports an extra sha that is not a matching commit', () => {
    const l = base()
    l.fixes[C] = { class: 'parsing-bounds', property: null }
    expect(run(l)).toEqual([expect.stringContaining('not a fix-subject commit')])
  })

  it('reports an ancestor whose subject does not match the filter', () => {
    const l = base()
    l.fixes[B] = { class: 'parsing-bounds', property: null }
    expect(run(l)).toEqual([expect.stringContaining('not a fix-subject commit')])
  })

  it('accepts a curated nonmatching ancestor and validates its property', () => {
    const l = base()
    l.curated = [{ sha: B, reason: 'Changes the broken transition atomically' }]
    l.fixes[B] = { class: 'parsing-bounds', property: 'prop_curated_fix' }
    expect(run(l)).toEqual([])
    expect(run(l, false)).toEqual([expect.stringContaining('no test declaration')])
  })

  it('requires a ledger entry for an evidence-backed ancestor', () => {
    const l = base()
    l.curated = [{ sha: B, reason: 'Changes the broken transition atomically' }]
    expect(run(l)).toEqual([expect.stringContaining('has no ledger entry')])
  })

  it.each([
    [[{ sha: C, reason: 'evidence' }], 'outside the cutoff ancestry'],
    [[{ sha: B, reason: '  ' }], 'needs an evidence reason'],
    [
      [
        { sha: B, reason: 'evidence' },
        { sha: B, reason: 'evidence' },
      ],
      'duplicate curated fix',
    ],
    [[{ sha: A, reason: 'evidence' }], 'title-matched fix must not be curated'],
    [[{ sha: 'HEAD', reason: 'evidence' }], 'full 40-hex commit sha'],
  ] as const)('rejects invalid curated selection %j', (curated, diagnostic) => {
    const l = base()
    l.curated = [...curated]
    l.fixes[B] = { class: 'parsing-bounds', property: null }
    expect(run(l)).toContainEqual(expect.stringContaining(diagnostic))
  })

  it.each(['', '--all', 'e5d2d1af', 'HEAD', 'A'.repeat(40)])('rejects cutoff %j', (cutoff) => {
    expect(run({ ...base(), cutoff })).toEqual([expect.stringContaining('cutoff')])
  })

  it('reports an unknown class', () => {
    const l = base()
    l.fixes[A] = { class: 'nope', property: null }
    expect(run(l)).toEqual([expect.stringContaining('unknown class')])
  })

  it.each(['toString', 'constructor', '__proto__', 'hasOwnProperty'])(
    'rejects the prototype name %s as a class',
    (name) => {
      const l = base()
      l.fixes[A] = { class: name, property: null }
      expect(run(l)).toEqual([expect.stringContaining('unknown class')])
    }
  )

  it('reports a null class without a valid reason', () => {
    const l = base()
    l.fixes[A] = { class: null, property: null, reason: 'because' }
    expect(run(l)).toEqual([expect.stringContaining('needs a reason')])
  })

  it('accepts a null class with a valid reason', () => {
    const l = base()
    l.fixes[A] = { class: null, property: null, reason: 'docs' }
    expect(run(l)).toEqual([])
  })

  it('reports a property with no test declaration', () => {
    const l = base()
    l.fixes[A] = { class: 'parsing-bounds', property: 'prop_parsing_bounds_x' }
    expect(run(l, false)).toEqual([expect.stringContaining('no test declaration')])
    expect(run(l, true)).toEqual([])
  })

  it.each(['!!', 'propertyExists', 'prop_Upper', 'prop_', 'prop-x', 'x prop_x'])(
    'rejects the illegal property name %j without a lookup',
    (property) => {
      const l = base()
      l.fixes[A] = { class: 'parsing-bounds', property }
      let looked = false
      const failures = checkLedger({
        ledger: l,
        commits,
        propertyExists: () => (looked = true),
      })
      expect(failures).toEqual([expect.stringContaining('must match')])
      expect(looked).toBe(false)
    }
  )
})

describe('property test lookup', () => {
  const name = 'prop_parsing_bounds_rejects_oversize'

  it.each([
    ['#[test]', `#[test]\nfn ${name}() {}`],
    ['tokio::test with args', `#[tokio::test(flavor = "multi_thread")]\nasync fn ${name}() {}`],
    [
      'sqlx::test, other attributes, blank line',
      `#[sqlx::test]\n#[serial]\n\npub async fn ${name}(pool: PgPool) {}`,
    ],
    ['a doc comment between', `#[test]\n/// Oversize input is rejected.\nfn ${name}() {}`],
    [
      'proptest! block',
      `proptest! {\n  #![proptest_config(Config::default())]\n  fn ${name}(n in 0u32..9) {\n    prop_assert!(n < 9);\n  }\n}`,
    ],
  ])('credits a Rust test: %s', (_label, source) => {
    expect(hasPropertyTest(name, [source])).toBe(true)
  })

  it.each([
    ['it', `it('${name}', () => {})`],
    ['test.concurrent', `test.concurrent("${name}", () => {})`],
    ['it.each', `it.each([[1], [2]])('${name}', (n) => {})`],
    ['test.each, indented', `  test.each([1, 2])(\`${name}\`, (n) => {})`],
  ])('credits a TS test: %s', (_label, source) => {
    expect(hasPropertyTest(name, [source])).toBe(true)
  })

  it.each([
    ['a free-standing reference', `const propertyExists = () => true`],
    ['a key name', `const fixes = { ${name}: true }`],
    ['a line comment', `// ${name}`],
    ['a longer title', `it('${name} extra words', () => {})`],
    ['a longer fn name', `#[test]\nfn ${name}_more() {}`],
    ['a call site', `let ${name} = 1; ${name}(2)`],
    ['a commented-out Rust test', `// #[test]\n// fn ${name}() {}`],
    ['a Rust test in a block comment', `/*\n#[test]\nfn ${name}() {}\n*/`],
    ['a plain Rust helper', `fn ${name}() -> u32 { 1 }`],
    ['a helper after a non-test attribute', `#[inline]\nfn ${name}() {}`],
    ['an ignored Rust test', `#[test]\n#[ignore]\nfn ${name}() {}`],
    ['an ignored proptest', `proptest! {\n  #[ignore]\n  fn ${name}(n in 0u32..9) {}\n}`],
    [
      'a helper after a proptest! block',
      `proptest! {\n  fn other(n in 0u32..9) {}\n}\nfn ${name}() {}`,
    ],
    ['it.skip', `it.skip('${name}', () => {})`],
    ['test.skip.each', `test.skip.each([1])('${name}', () => {})`],
    ['it.todo', `it.todo('${name}')`],
    ['xit', `xit('${name}', () => {})`],
    ['xtest', `xtest('${name}', () => {})`],
    ['a concatenated title', `it('prop_parsing_bounds_' + 'rejects_oversize', () => {})`],
    ['a concatenated title starting with the name', `it('${name}' + '', () => {})`],
    ['a templated title', `it(\`prop_parsing_bounds_\${'rejects_oversize'}\`, () => {})`],
    ['a commented-out TS test', `// it('${name}', () => {})`],
  ])('does not credit %s', (_label, source) => {
    expect(hasPropertyTest(name, [source])).toBe(false)
  })

  it('never matches an illegal name', () => {
    expect(hasPropertyTest('!!', ['#[test]\nfn !!() {}', "it('!!', () => {})"])).toBe(false)
    expect(hasPropertyTest('propertyExists', ['#[test]\nfn propertyExists() {}'])).toBe(false)
  })
})
