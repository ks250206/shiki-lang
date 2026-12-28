import assert from 'node:assert/strict'
import test from 'node:test'
import { checkCliReference } from '../../scripts/check_cli_reference.mjs'

test('JA and EN CLI reference docs stay in sync with HELP, OPTIONS, and explain()', () => {
  const errors = checkCliReference()
  assert.deepEqual(errors, [])
})
