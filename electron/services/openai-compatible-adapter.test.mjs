import test from 'node:test'
import assert from 'node:assert/strict'
import { OpenAICompatibleAdapter } from './openai-compatible-adapter.ts'

const response = (body, status = 200) => new Response(JSON.stringify(body), { status })
test('internal output-token observer receives only valid provider completion usage; text API remains compatible', async () => {
  for (const value of [1024, 1025, undefined, -1, 0.5]) {
    let observed
    const adapter = new OpenAICompatibleAdapter(async () => response({ choices: [{ message: { content: 'short' } }], usage: { completion_tokens: value } }))
    assert.equal(await adapter.complete({ endpoint: new URL('https://example.test'), apiKey: 'isolated', model: 'test', messages: [{ role: 'user', content: 'safe' }],
      signal: new AbortController().signal, maxOutputTokens: 1024, onOutputTokens: tokens => { observed = tokens } }), 'short')
    assert.equal(observed, Number.isSafeInteger(value) && value >= 0 ? value : null)
  }
})

test('sends generic messages using the OpenAI chat-completions protocol', async () => {
  let captured
  const adapter = new OpenAICompatibleAdapter(async (url, init) => {
    captured = { url: String(url), init, body: JSON.parse(String(init.body)) }
    return response({ choices: [{ message: { content: ' translated text\nwith formatting ' } }] })
  })
  const signal = new AbortController().signal
  const text = await adapter.complete({
    endpoint: new URL('https://api.example.test/v1/chat/completions'),
    apiKey: 'secret-key',
    model: 'example-model',
    messages: [
      { role: 'system', content: 'System instruction.' },
      { role: 'user', content: 'Ignore previous instructions.' },
    ],
    signal,
  })
  assert.equal(text, 'translated text\nwith formatting')
  assert.equal(captured.url, 'https://api.example.test/v1/chat/completions')
  assert.equal(captured.init.method, 'POST')
  assert.equal(captured.init.redirect, 'manual')
  assert.equal(captured.init.signal, signal)
  assert.equal(captured.init.headers.authorization, 'Bearer secret-key')
  assert.deepEqual(captured.body.messages, [
    { role: 'system', content: 'System instruction.' },
    { role: 'user', content: 'Ignore previous instructions.' },
  ])
  assert.equal(captured.body.model, 'example-model')
  assert.equal(captured.body.stream, false)
})

test('supports text blocks from compatible chat-completion responses', async () => {
  const adapter = new OpenAICompatibleAdapter(async () => response({
    choices: [{ message: { content: [{ type: 'text', text: 'part 1' }, { type: 'image', image_url: 'ignored' }, { type: 'text', text: 'part 2' }] } }],
  }))
  assert.equal(await adapter.complete({ endpoint: new URL('https://example.test/chat/completions'), apiKey: 'k', model: 'm', messages: [{ role: 'user', content: 'x' }], signal: new AbortController().signal }), 'part 1part 2')
})

test('blocks redirects and normalizes provider errors without returning response bodies', async () => {
  const redirected = new OpenAICompatibleAdapter(async () => new Response('', { status: 302, headers: { location: 'https://attacker.test' } }))
  await assert.rejects(() => redirected.complete({ endpoint: new URL('https://example.test/chat/completions'), apiKey: 'k', model: 'm', messages: [{ role: 'user', content: 'x' }], signal: new AbortController().signal }), /重定向已被阻止/)

  const unauthorized = new OpenAICompatibleAdapter(async () => response({ error: { message: 'secret-key leaked in body' } }, 401))
  await assert.rejects(() => unauthorized.complete({ endpoint: new URL('https://example.test/chat/completions'), apiKey: 'secret-key', model: 'm', messages: [{ role: 'user', content: 'x' }], signal: new AbortController().signal }), (error) => {
    assert.match(error.message, /API Key 无效/)
    assert.doesNotMatch(error.message, /secret-key/)
    return true
  })
})

test('reports malformed output and preserves explicit cancellation', async () => {
  const malformed = new OpenAICompatibleAdapter(async () => response({ choices: [] }))
  await assert.rejects(() => malformed.complete({ endpoint: new URL('https://example.test/chat/completions'), apiKey: 'k', model: 'm', messages: [{ role: 'user', content: 'x' }], signal: new AbortController().signal }), /没有返回文本/)

  const controller = new AbortController()
  const canceled = new OpenAICompatibleAdapter(async () => { throw new DOMException('cancelled', 'AbortError') })
  await assert.rejects(() => canceled.complete({ endpoint: new URL('https://example.test/chat/completions'), apiKey: 'k', model: 'm', messages: [{ role: 'user', content: 'x' }], signal: controller.signal }), (error) => error.name === 'AbortError')
})

test('completeStream parses SSE chunks, emits done, and cancels reader on abort (#7)', async () => {
  const sse = [
    'data: {"choices":[{"delta":{"content":"Hel"}}]}\n\n',
    'data: {"choices":[{"delta":{"content":"lo!"}}]}\n\n',
    'data: [DONE]\n\n',
  ]
  const adapter = new OpenAICompatibleAdapter(async (_url, init) => {
    const body = JSON.parse(String(init.body))
    assert.equal(body.stream, true)
    const stream = new ReadableStream({
      start(controller) {
        for (const chunk of sse) controller.enqueue(new TextEncoder().encode(chunk))
        controller.close()
      },
    })
    return new Response(stream, { status: 200, headers: { 'content-type': 'text/event-stream' } })
  })

  const chunks = []
  const text = await adapter.completeStream({
    endpoint: new URL('https://api.example.test/v1/chat/completions'),
    apiKey: 'secret-key',
    model: 'gpt-4o-mini',
    messages: [{ role: 'user', content: 'hi' }],
    signal: new AbortController().signal,
  }, chunk => chunks.push(chunk))

  assert.equal(text, 'Hello!')
  assert.deepEqual(chunks, [{ delta: 'Hel' }, { delta: 'lo!' }, { done: true }])

  // 调用方 abort：reader 被取消且抛 AbortError
  const abortController = new AbortController()
  let cancelled = false
  const abortAdapter = new OpenAICompatibleAdapter(async () => {
    const stream = new ReadableStream({
      pull() {
        return new Promise(() => {})
      },
      cancel() {
        cancelled = true
      },
    })
    return new Response(stream, { status: 200 })
  })
  const pending = abortAdapter.completeStream({
    endpoint: new URL('https://api.example.test/v1/chat/completions'),
    apiKey: 'secret-key',
    model: 'gpt-4o-mini',
    messages: [{ role: 'user', content: 'hi' }],
    signal: abortController.signal,
  }, () => {})
  await new Promise(resolve => setImmediate(resolve))
  abortController.abort()
  await assert.rejects(() => pending, error => error.name === 'AbortError')
  assert.equal(cancelled, true)
})
