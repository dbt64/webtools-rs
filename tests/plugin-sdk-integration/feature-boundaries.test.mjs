import test from 'node:test'
import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import { validateInvocationContext } from 'webtools-plugin-sdk/internal/web/invocation-context.mjs'
import { parseFeatureInvocationRequest } from '../../src/shared/feature-invocation-contracts.ts'
import { parseFeatureProjectionV2 } from '../../src/shared/feature-contracts.ts'

const cases = JSON.parse(await readFile(new URL('../fixtures/feature-boundaries.json', import.meta.url), 'utf8'))

// Only the wire envelope includes a timestamp. The SDK validates the inner context.
function checkContext(context, host, sdk) {
  const request = { ...cases.request, context: { ...context, capturedAtUnixMs: 1 } }
  assert.equal(parseFeatureInvocationRequest(request) !== null, host)
  if (sdk) assert.deepEqual(validateInvocationContext(context), context)
  else assert.throws(() => validateInvocationContext(context), { code: 'INVALID_REQUEST' })
}

for (const row of cases.text) {
  test('shared UTF-8 boundary: ' + row.source + ' / ' + row.bytes + ' bytes of ' + row.unit, () => {
    const text = row.unit.repeat(row.count) + (row.suffix ?? '')
    assert.equal(Buffer.byteLength(text), row.bytes)
    checkContext({ type: 'text', source: row.source, text }, row.host, row.sdk)
  })
}

for (const { count, valid } of cases.files) {
  test('shared file selection: ' + count, () => {
    const items = Array.from({ length: count }, (_, i) => ({ kind: 'file', path: 'C:\\test\\' + i + '.txt' }))
    checkContext({ type: 'files', source: 'explorer-selection', items }, valid, valid)
  })
}

for (const { name, fields, valid } of cases.optional) {
  test('shared invocation fields: ' + name, () => {
    assert.equal(parseFeatureInvocationRequest({ ...cases.request, ...fields }) !== null, valid)
  })
}

test('legacy projection without over stays readable and rejects invalid flag types', () => {
  const legacy = structuredClone(cases.legacyProjection)
  const parsed = parseFeatureProjectionV2(legacy)
  assert.deepEqual(parsed.features[0].ref, legacy.features[0].ref)
  assert.equal(parsed.features[0].over, undefined)
  legacy.features[0].over = 'false'
  assert.equal(parseFeatureProjectionV2(legacy), null)
})
