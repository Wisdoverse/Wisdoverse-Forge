import { describe, expect, it } from 'vitest'
import { checkLedger } from '../../../scripts/fix-ledger.mjs'

const A = 'a'.repeat(40)
const B = 'b'.repeat(40)
const commits = [
  { sha: A, subject: 'fix(api): reject bad input (#1)' },
  { sha: B, subject: 'feat: something new' },
]
const base = () => ({
  classes: { 'parsing-bounds': 'x' },
  fixes: { [A]: { class: 'parsing-bounds', property: null } } as Record<string, unknown>,
})
const run = (ledger: { classes: object; fixes: Record<string, unknown> }, found = true) =>
  checkLedger({
    ledger,
    commits,
    history: new Set([A, B]),
    propertyExists: () => found,
  })

describe('fix ledger check', () => {
  it('passes a valid ledger', () => {
    expect(run(base())).toEqual([])
  })

  it('reports a fix commit with no entry', () => {
    expect(run({ ...base(), fixes: {} })).toEqual([expect.stringContaining('missing entry')])
  })

  it('reports an unknown class', () => {
    const l = base()
    l.fixes[A] = { class: 'nope', property: null }
    expect(run(l)).toEqual([expect.stringContaining('unknown class')])
  })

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

  it('reports a sha that is not on the history', () => {
    const l = base()
    l.fixes['c'.repeat(40)] = { class: 'parsing-bounds', property: null }
    expect(run(l)).toEqual([expect.stringContaining('not on the history')])
  })

  it('reports an unknown property name', () => {
    const l = base()
    l.fixes[A] = { class: 'parsing-bounds', property: 'prop_parsing_bounds_x' }
    expect(run(l, false)).toEqual([expect.stringContaining('not found')])
    expect(run(l, true)).toEqual([])
  })
})
