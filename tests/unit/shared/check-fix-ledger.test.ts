import { describe, expect, it } from 'vitest'
import { checkLedger, hasPropertyTest } from '../../../scripts/fix-ledger.mjs'

const A = 'a'.repeat(40)
const B = 'b'.repeat(40)
const C = 'c'.repeat(40)
const commits = [
  { sha: A, subject: 'fix(api): reject bad input (#1)' },
  { sha: B, subject: 'feat: something new' },
]
type Ledger = { cutoff: string; classes: object; fixes: Record<string, unknown> }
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

  it('finds a Rust test function', () => {
    expect(hasPropertyTest(name, [`#[test]\nfn ${name}() {}`])).toBe(true)
    expect(hasPropertyTest(name, [`proptest! {\n  fn ${name}(n in 0u32..9) {}\n}`])).toBe(true)
  })

  it('finds a TS test title equal to the name', () => {
    expect(hasPropertyTest(name, [`it('${name}', () => {})`])).toBe(true)
    expect(hasPropertyTest(name, [`test.concurrent("${name}", () => {})`])).toBe(true)
  })

  it.each([
    `const propertyExists = () => true`,
    `const fixes = { ${name}: true }`,
    `// ${name}`,
    `it('${name} extra words', () => {})`,
    `fn ${name}_more() {}`,
    `let ${name} = 1; ${name}(2)`,
  ])('does not match %j', (source) => {
    expect(hasPropertyTest(name, [source])).toBe(false)
  })

  it('never matches an illegal name', () => {
    expect(hasPropertyTest('!!', ['fn !!() {}', "it('!!', () => {})"])).toBe(false)
    expect(hasPropertyTest('propertyExists', ['fn propertyExists() {}'])).toBe(false)
  })
})
