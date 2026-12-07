import test from 'node:test'
import assert from 'node:assert/strict'
import { resolveInitialThemeFromSearch } from './theme.ts'

test('resolveInitialThemeFromSearch parses valid query params and ignores unknown values', () => {
  assert.deepEqual(
    resolveInitialThemeFromSearch('?initialTheme=light&initialPalette=fluenzy'),
    { theme: 'light', palette: 'fluenzy' },
  )
  assert.deepEqual(
    resolveInitialThemeFromSearch('?initialTheme=invalid&initialPalette=unknown'),
    {},
  )
  assert.deepEqual(resolveInitialThemeFromSearch(''), {})
})
