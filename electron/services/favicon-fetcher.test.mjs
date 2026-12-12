import assert from 'node:assert/strict'
import test from 'node:test'
import { fetchWebsiteMetadata, isProxyRuleActive } from './favicon-fetcher.ts'

const PNG_BYTES = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d])
const ICO_BYTES = new Uint8Array([0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x10, 0x10])

function encodeText(value) {
  return new TextEncoder().encode(value)
}

test('isProxyRuleActive distinguishes system proxy rules from DIRECT', () => {
  assert.equal(isProxyRuleActive('PROXY 127.0.0.1:7897'), true)
  assert.equal(isProxyRuleActive('SOCKS5 127.0.0.1:1080; DIRECT'), true)
  assert.equal(isProxyRuleActive('DIRECT'), false)
  assert.equal(isProxyRuleActive('DIRECT; '), false)
  assert.equal(isProxyRuleActive(undefined), false)
})

test('uses proxy rules without failing on poisoned local DNS while still blocking literal private IPs and localhost', async () => {
  let lookupCalls = 0
  const requested = []
  let bitmapAcceptHeader = ''
  const transport = {
    resolveProxy: async () => 'PROXY 127.0.0.1:7897',
    request: async ({ url, headers }) => {
      requested.push(url.toString())
      if (url.pathname === '/') {
        return {
          status: 200,
          headers: { 'content-type': 'text/html; charset=utf-8' },
          bytes: encodeText('<html><head><title>Video Hub</title><link rel="icon" type="image/png" sizes="48x48" href="/icon-48.png"></head></html>'),
        }
      }
      if (url.pathname === '/icon-48.png') {
        bitmapAcceptHeader = headers.accept ?? ''
        return { status: 200, headers: { 'content-type': 'image/png' }, bytes: PNG_BYTES }
      }
      return { status: 404, headers: {}, bytes: new Uint8Array() }
    },
  }

  const meta = await fetchWebsiteMetadata(new URL('https://video.example/'), {
    transport,
    lookupHost: async () => {
      lookupCalls += 1
      return [{ address: '127.0.0.1' }]
    },
  })
  assert.equal(lookupCalls, 0)
  assert.equal(meta.title, 'Video Hub')
  assert.match(meta.favicon ?? '', /^data:image\/png;base64,/)
  assert.equal(bitmapAcceptHeader.includes('image/webp'), false)
  assert.deepEqual(requested, ['https://video.example/', 'https://video.example/icon-48.png'])

  const blockedRequests = []
  const blockedTransport = {
    resolveProxy: async () => 'PROXY 127.0.0.1:7897',
    request: async ({ url }) => {
      blockedRequests.push(url.toString())
      return { status: 200, headers: { 'content-type': 'image/png' }, bytes: PNG_BYTES }
    },
  }
  for (const target of ['http://localhost:3000/', 'http://127.0.0.1:8080/', 'http://198.18.0.1/']) {
    const blocked = await fetchWebsiteMetadata(new URL(target), { transport: blockedTransport })
    assert.equal(blocked.favicon, undefined)
  }
  assert.deepEqual(blockedRequests, [])
})

test('allows public domain resolved to TUN Fake-IP 198.18.0.0/15 under DIRECT while blocking RFC1918 DNS', async () => {
  const transport = {
    resolveProxy: async () => 'DIRECT',
    request: async ({ url }) => {
      if (url.pathname === '/favicon.ico') {
        return { status: 200, headers: { 'content-type': 'application/octet-stream' }, bytes: ICO_BYTES }
      }
      return { status: 404, headers: {}, bytes: new Uint8Array() }
    },
  }

  const fakeIpResult = await fetchWebsiteMetadata(new URL('https://tun-site.example/'), {
    transport,
    lookupHost: async () => [{ address: '198.18.0.42' }],
  })
  assert.match(fakeIpResult.favicon ?? '', /^data:image\/x-icon;base64,/)

  const lanResult = await fetchWebsiteMetadata(new URL('https://lan-site.example/'), {
    transport,
    lookupHost: async () => [{ address: '192.168.1.10' }],
  })
  assert.equal(lanResult.favicon, undefined)
})

test('reads HTML prefix safely, ignores mask-icon, follows redirects, and picks bitmap icons beyond the 3rd link', async () => {
  const seenOptions = []
  const transport = {
    resolveProxy: async () => 'PROXY 127.0.0.1:7897',
    request: async (options) => {
      seenOptions.push({ url: options.url.toString(), truncateOnLimit: options.truncateOnLimit, stopAtHeadEnd: options.stopAtHeadEnd })
      if (options.url.toString() === 'https://short.example/') {
        return { status: 302, headers: {}, bytes: new Uint8Array(), location: 'https://www.final.example/home' }
      }
      if (options.url.toString() === 'https://www.final.example/home') {
        return {
          status: 200,
          truncated: true,
          headers: { 'content-type': 'text/html' },
          bytes: encodeText([
            '<html><head><title>Final Site &amp; Docs</title>',
            '<link rel="preload stylesheet" href="/icons.css">',
            '<link rel="mask-icon" href="/mask.svg" color="#000">',
            '<link rel="icon" type="image/svg+xml" href="/logo.svg">',
            '<link rel="fluid-icon" href="/fluid.png">',
            '<link rel="alternate icon" type="image/png" sizes="64x64" href="/site-64.png">',
            '</head>',
          ].join('')),
        }
      }
      if (options.url.toString() === 'https://www.final.example/site-64.png') {
        return { status: 200, headers: { 'content-type': 'image/png' }, bytes: PNG_BYTES }
      }
      return { status: 404, headers: {}, bytes: new Uint8Array() }
    },
  }

  const meta = await fetchWebsiteMetadata(new URL('https://short.example/'), { transport })
  assert.equal(meta.title, 'Final Site & Docs')
  assert.match(meta.favicon ?? '', /^data:image\/png;base64,/)
  assert.equal(seenOptions[0].truncateOnLimit, true)
  assert.equal(seenOptions[0].stopAtHeadEnd, true)
  assert.equal(seenOptions[2].url, 'https://www.final.example/site-64.png')
  assert.equal(seenOptions[2].truncateOnLimit, false)
})

test('returns sanitized svgFavicon fallback when a site only declares an SVG icon and rejects script-bearing SVG', async () => {
  const safeSvg = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><rect width="32" height="32" fill="#42b883"/></svg>'
  const unsafeSvg = '<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>'

  const makeTransport = (svgBody) => ({
    resolveProxy: async () => 'PROXY 127.0.0.1:7897',
    request: async ({ url }) => {
      if (url.pathname === '/') {
        return {
          status: 200,
          headers: { 'content-type': 'text/html' },
          bytes: encodeText('<html><head><title>Vue Docs</title><link rel="icon" href="/logo.svg"></head></html>'),
        }
      }
      if (url.pathname === '/logo.svg') {
        return { status: 200, headers: { 'content-type': 'image/svg+xml' }, bytes: encodeText(svgBody) }
      }
      return { status: 404, headers: {}, bytes: new Uint8Array() }
    },
  })

  const safeResult = await fetchWebsiteMetadata(new URL('https://svg-only.example/'), { transport: makeTransport(safeSvg) })
  assert.equal(safeResult.title, 'Vue Docs')
  assert.equal(safeResult.favicon, undefined)
  assert.match(safeResult.svgFavicon ?? '', /^data:image\/svg\+xml;base64,/)

  const unsafeResult = await fetchWebsiteMetadata(new URL('https://svg-only.example/'), { transport: makeTransport(unsafeSvg) })
  assert.equal(unsafeResult.favicon, undefined)
  assert.equal(unsafeResult.svgFavicon, undefined)
})
