export const modalNameCases = [
  { label: 'empty', input: '', expected: null },
  { label: 'spaces', input: '   ', expected: null },
  { label: 'nonbreaking spaces', input: '\u00a0\u00a0', expected: null },
  { label: 'mixed whitespace', input: ' \u00a0 ', expected: null },
  { label: 'plain name', input: 'Ship the fix', expected: 'Ship the fix' },
  { label: 'padded name', input: '  Ship the fix  ', expected: 'Ship the fix' },
  { label: 'padded Unicode name', input: '\u00a0修正 计划 \u00a0', expected: '修正 计划' },
] as const
