import { lookup } from 'node:dns/promises'
import { isIP } from 'node:net'

const MAX_PAGE_BYTES = 256 * 1024
const MAX_ICON_BYTES = 256 * 1024
const REQUEST_TIMEOUT_MS = 8000
const MAX_REDIRECTS = 5
const MAX_BITMAP_CANDIDATES = 8
const MAX_SVG_CANDIDATES = 2
const BROWSER_USER_AGENT = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36'

export interface WebsiteMetadata {
  title?: string
  favicon?: string
  svgFavicon?: string
}

export interface MetadataHttpRequestOptions {
  url: URL
  headers: Record<string, string>
  timeoutMs: number
  maxBytes: number
  truncateOnLimit: boolean
  stopAtHeadEnd?: boolean
}

export interface MetadataHttpResponse {
  status: number
  headers: Record<string, string | string[] | undefined>
  bytes: Uint8Array
  truncated?: boolean
  location?: string
}

export interface MetadataHttpTransport {
  resolveProxy?: (url: string) => Promise<string>
  request: (options: MetadataHttpRequestOptions) => Promise<MetadataHttpResponse>
}

export interface FetchWebsiteMetadataOptions {
  transport?: MetadataHttpTransport
  lookupHost?: (hostname: string) => Promise<Array<{ address: string }>>
}

interface BoundedResponse {
  bytes: Uint8Array
  contentType: string
  finalUrl: URL
}

interface ElectronNetRequest {
  setHeader(name: string, value: string): void
  on(event: 'redirect', listener: (statusCode: number, method: string, redirectUrl: string) => void): void
  on(event: 'response', listener: (response: ElectronNetIncomingMessage) => void): void
  on(event: 'error', listener: (error: Error) => void): void
  on(event: 'abort', listener: () => void): void
  abort(): void
  end(): void
}

interface ElectronNetIncomingMessage {
  statusCode: number
  headers: Record<string, string | string[] | undefined>
  on(event: 'data', listener: (chunk: Buffer) => void): void
  on(event: 'end', listener: () => void): void
  on(event: 'error', listener: (error: Error) => void): void
  on(event: 'aborted', listener: () => void): void
}

interface ElectronRuntimeModule {
  app?: { isReady?: () => boolean }
  net?: { request: (options: { url: string; redirect: 'manual' }) => ElectronNetRequest }
  session?: { defaultSession?: { resolveProxy: (url: string) => Promise<string> } }
}

let cachedElectronModule: Promise<ElectronRuntimeModule | null> | undefined

/** 按需加载 Electron 主进程模块，保证纯 Node 单测环境也能直接导入本模块。 */
async function loadElectronRuntime(): Promise<ElectronRuntimeModule | null> {
  if (!cachedElectronModule) {
    cachedElectronModule = import('electron')
      .then((mod) => {
        const runtime = (mod.default ?? mod) as ElectronRuntimeModule
        return runtime && typeof runtime.net?.request === 'function' ? runtime : null
      })
      .catch(() => null)
  }
  const runtime = await cachedElectronModule
  if (!runtime || runtime.app?.isReady?.() === false) return null
  return runtime
}

function safeHttpUrl(value: string | URL): URL {
  const url = value instanceof URL ? new URL(value) : new URL(value)
  if (url.protocol !== 'http:' && url.protocol !== 'https:') throw new Error('Only HTTP and HTTPS icons are supported.')
  url.username = ''
  url.password = ''
  return url
}

/** 判断是否为代理 TUN 模式常用的 Fake-IP 网段（RFC 2544: 198.18.0.0/15）。 */
function isFakeIpIpv4(address: string): boolean {
  const parts = address.split('.').map(Number)
  return parts.length === 4
    && parts.every((part) => Number.isInteger(part) && part >= 0 && part <= 255)
    && parts[0] === 198
    && (parts[1] === 18 || parts[1] === 19)
}

function isPrivateIpv4(address: string, options?: { allowFakeIp?: boolean }): boolean {
  const parts = address.split('.').map(Number)
  if (parts.length !== 4 || parts.some((part) => !Number.isInteger(part) || part < 0 || part > 255)) return true
  const [first, second] = parts
  if (options?.allowFakeIp && first === 198 && (second === 18 || second === 19)) return false
  return first === 0 || first === 10 || first === 127 || first >= 224
    || (first === 100 && second >= 64 && second <= 127)
    || (first === 169 && second === 254)
    || (first === 172 && second >= 16 && second <= 31)
    || (first === 192 && (second === 0 || second === 168))
    || (first === 198 && (second === 18 || second === 19 || second === 51))
    || (first === 203 && second === 0)
}

function isPrivateIp(address: string, options?: { allowFakeIp?: boolean }): boolean {
  const version = isIP(address)
  if (version === 4) return isPrivateIpv4(address, options)
  if (version !== 6) return true
  const normalized = address.toLowerCase()
  if (normalized.startsWith('::ffff:')) return isPrivateIpv4(normalized.slice(7), options)
  return normalized === '::' || normalized === '::1'
    || /^f[cd]/.test(normalized)
    || /^fe[89ab]/.test(normalized)
    || /^ff/.test(normalized)
    || normalized.startsWith('64:ff9b:')
}

/** 解析 Chromium resolveProxy 字符串，判断目标 URL 是否经过代理而非纯直连。 */
export function isProxyRuleActive(proxyRule: string | undefined): boolean {
  if (!proxyRule) return false
  return proxyRule
    .split(';')
    .map((entry) => entry.trim().toUpperCase())
    .some((entry) => entry.length > 0 && entry !== 'DIRECT')
}

async function assertPublicDestination(
  url: URL,
  usesProxy: boolean,
  lookupHost: (hostname: string) => Promise<Array<{ address: string }>>,
): Promise<void> {
  const host = url.hostname.replace(/^\[|\]$/g, '').toLowerCase()
  if (host === 'localhost' || host.endsWith('.localhost') || host.endsWith('.local') || host.endsWith('.internal')) {
    throw new Error('Local network icon requests are blocked.')
  }
  // 字面量私网 IP 无论是否走代理一律拦截，防止绕过本地地址保护。
  if (isIP(host)) {
    if (isPrivateIp(host)) throw new Error('Private network icon requests are blocked.')
    return
  }
  // 命中系统/PAC 代理时域名由代理服务器解析，跳过本机 DNS 校验以避免污染 IP 或 Fake-IP 误杀。
  if (usesProxy) return

  const addresses = await lookupHost(host)
  if (!addresses.length || addresses.some(({ address }) => isPrivateIp(address, { allowFakeIp: isFakeIpIpv4(address) }))) {
    throw new Error('Private network icon requests are blocked.')
  }
}

function readHeaderValue(headers: Record<string, string | string[] | undefined>, name: string): string {
  const target = name.toLowerCase()
  for (const [key, value] of Object.entries(headers)) {
    if (key.toLowerCase() !== target || value === undefined) continue
    return Array.isArray(value) ? value[0] ?? '' : value
  }
  return ''
}

function concatBytes(chunks: Uint8Array[], totalLength: number): Uint8Array {
  const result = new Uint8Array(totalLength)
  let offset = 0
  for (const chunk of chunks) {
    result.set(chunk, offset)
    offset += chunk.byteLength
  }
  return result
}

function hasHtmlHeadEnded(chunks: Uint8Array[]): boolean {
  const tailChunks = chunks.slice(-3)
  let tailLength = 0
  for (const chunk of tailChunks) tailLength += chunk.byteLength
  const sample = new TextDecoder().decode(concatBytes(tailChunks, tailLength))
  return /<\/head\s*>/i.test(sample)
}

function createElectronTransport(runtime: ElectronRuntimeModule): MetadataHttpTransport {
  const netModule = runtime.net!
  const defaultSession = runtime.session?.defaultSession
  return {
    resolveProxy: defaultSession
      ? (url: string) => defaultSession.resolveProxy(url).catch(() => 'DIRECT')
      : undefined,
    request: (options) => new Promise<MetadataHttpResponse>((resolve, reject) => {
      const req = netModule.request({ url: options.url.toString(), redirect: 'manual' })
      let settled = false
      const timer = setTimeout(() => {
        if (settled) return
        settled = true
        req.abort()
        reject(new Error('Icon request timed out.'))
      }, options.timeoutMs)

      const finishResolve = (value: MetadataHttpResponse): void => {
        if (settled) return
        settled = true
        clearTimeout(timer)
        resolve(value)
      }
      const finishReject = (error: Error): void => {
        if (settled) return
        settled = true
        clearTimeout(timer)
        reject(error)
      }

      for (const [key, value] of Object.entries(options.headers)) req.setHeader(key, value)

      req.on('redirect', (statusCode, _method, redirectUrl) => {
        finishResolve({
          status: statusCode,
          headers: { location: redirectUrl },
          bytes: new Uint8Array(),
          location: redirectUrl,
        })
        req.abort()
      })

      req.on('response', (response) => {
        const declaredSize = Number(readHeaderValue(response.headers, 'content-length'))
        if (!options.truncateOnLimit && Number.isFinite(declaredSize) && declaredSize > options.maxBytes) {
          finishReject(new Error('Icon response is too large.'))
          req.abort()
          return
        }

        const chunks: Uint8Array[] = []
        let total = 0

        response.on('data', (chunk) => {
          if (settled) return
          const bytes = new Uint8Array(chunk.buffer, chunk.byteOffset, chunk.byteLength)
          if (total + bytes.byteLength > options.maxBytes) {
            if (!options.truncateOnLimit) {
              finishReject(new Error('Icon response is too large.'))
              req.abort()
              return
            }
            const remaining = options.maxBytes - total
            if (remaining > 0) {
              chunks.push(bytes.subarray(0, remaining))
              total += remaining
            }
            finishResolve({
              status: response.statusCode,
              headers: response.headers,
              bytes: concatBytes(chunks, total),
              truncated: true,
            })
            req.abort()
            return
          }

          chunks.push(bytes)
          total += bytes.byteLength

          if (options.stopAtHeadEnd && hasHtmlHeadEnded(chunks)) {
            finishResolve({
              status: response.statusCode,
              headers: response.headers,
              bytes: concatBytes(chunks, total),
              truncated: true,
            })
            req.abort()
          }
        })

        response.on('end', () => {
          finishResolve({
            status: response.statusCode,
            headers: response.headers,
            bytes: concatBytes(chunks, total),
          })
        })

        response.on('error', (error) => finishReject(error))
        response.on('aborted', () => finishReject(new Error('Icon request was aborted.')))
      })

      req.on('error', (error) => finishReject(error))
      req.on('abort', () => finishReject(new Error('Icon request was aborted.')))
      req.end()
    }),
  }
}

async function readFetchBody(response: Response, options: MetadataHttpRequestOptions): Promise<{ bytes: Uint8Array; truncated: boolean }> {
  const declaredSize = Number(response.headers.get('content-length'))
  if (!options.truncateOnLimit && Number.isFinite(declaredSize) && declaredSize > options.maxBytes) {
    throw new Error('Icon response is too large.')
  }
  if (!response.body) return { bytes: new Uint8Array(), truncated: false }

  const reader = response.body.getReader()
  const chunks: Uint8Array[] = []
  let total = 0
  while (true) {
    const { done, value } = await reader.read()
    if (done) break
    if (total + value.byteLength > options.maxBytes) {
      if (!options.truncateOnLimit) {
        await reader.cancel()
        throw new Error('Icon response is too large.')
      }
      const remaining = options.maxBytes - total
      if (remaining > 0) {
        chunks.push(value.subarray(0, remaining))
        total += remaining
      }
      await reader.cancel()
      return { bytes: concatBytes(chunks, total), truncated: true }
    }
    chunks.push(value)
    total += value.byteLength
    if (options.stopAtHeadEnd && hasHtmlHeadEnded(chunks)) {
      await reader.cancel()
      return { bytes: concatBytes(chunks, total), truncated: true }
    }
  }
  return { bytes: concatBytes(chunks, total), truncated: false }
}

function createNodeFetchTransport(): MetadataHttpTransport {
  return {
    request: async (options) => {
      const response = await fetch(options.url, {
        redirect: 'manual',
        signal: AbortSignal.timeout(options.timeoutMs),
        headers: options.headers,
      })
      const headers: Record<string, string> = {}
      response.headers.forEach((value, key) => { headers[key] = value })
      const location = response.headers.get('location') ?? undefined
      if ([301, 302, 303, 307, 308].includes(response.status)) {
        await response.body?.cancel().catch(() => undefined)
        return { status: response.status, headers, bytes: new Uint8Array(), location }
      }
      const { bytes, truncated } = await readFetchBody(response, options)
      return { status: response.status, headers, bytes, truncated, location }
    },
  }
}

async function resolveDefaultTransport(): Promise<MetadataHttpTransport> {
  const electronRuntime = await loadElectronRuntime()
  return electronRuntime ? createElectronTransport(electronRuntime) : createNodeFetchTransport()
}

async function fetchBounded(
  startUrl: URL,
  options: {
    maxBytes: number
    truncateOnLimit: boolean
    stopAtHeadEnd?: boolean
    accept: string
    transport: MetadataHttpTransport
    lookupHost: (hostname: string) => Promise<Array<{ address: string }>>
  },
): Promise<BoundedResponse> {
  let currentUrl = safeHttpUrl(startUrl)
  for (let redirects = 0; redirects <= MAX_REDIRECTS; redirects += 1) {
    const proxyRule = options.transport.resolveProxy
      ? await options.transport.resolveProxy(currentUrl.toString())
      : undefined
    await assertPublicDestination(currentUrl, isProxyRuleActive(proxyRule), options.lookupHost)

    const response = await options.transport.request({
      url: currentUrl,
      timeoutMs: REQUEST_TIMEOUT_MS,
      maxBytes: options.maxBytes,
      truncateOnLimit: options.truncateOnLimit,
      stopAtHeadEnd: options.stopAtHeadEnd,
      headers: {
        'user-agent': BROWSER_USER_AGENT,
        accept: options.accept,
      },
    })

    if ([301, 302, 303, 307, 308].includes(response.status)) {
      const location = response.location || readHeaderValue(response.headers, 'location')
      if (!location || redirects === MAX_REDIRECTS) throw new Error('Too many or invalid redirects.')
      currentUrl = safeHttpUrl(new URL(location, currentUrl))
      continue
    }
    if (response.status < 200 || response.status >= 300) {
      throw new Error(`Icon request failed with ${response.status}.`)
    }
    return {
      bytes: response.bytes,
      contentType: readHeaderValue(response.headers, 'content-type').split(';')[0].trim().toLowerCase(),
      finalUrl: currentUrl,
    }
  }
  throw new Error('Too many redirects.')
}

function parseAttributes(tag: string): Record<string, string> {
  const attributes: Record<string, string> = {}
  const expression = /([\w:-]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+)))?/g
  for (const match of tag.replace(/^<link\b/i, '').matchAll(expression)) {
    attributes[match[1].toLowerCase()] = match[2] ?? match[3] ?? match[4] ?? ''
  }
  return attributes
}

interface IconCandidate {
  url: URL
  priority: number
  isSvgHint: boolean
}

function parseMaxIconSize(sizes: string | undefined): number {
  if (!sizes) return 0
  let best = 0
  for (const match of sizes.matchAll(/(\d+)\s*x\s*(\d+)/gi)) {
    const width = Number.parseInt(match[1], 10)
    if (Number.isFinite(width) && width > best) best = width
  }
  return best
}

function isSvgLink(attributes: Record<string, string>, url: URL): boolean {
  const type = (attributes.type ?? '').toLowerCase()
  return type.includes('svg') || url.pathname.toLowerCase().endsWith('.svg')
}

function findDeclaredIcons(html: string, pageUrl: URL): { bitmaps: URL[]; svgs: URL[] } {
  const found: IconCandidate[] = []
  for (const match of html.matchAll(/<link\b[^>]*>/gi)) {
    const attributes = parseAttributes(match[0])
    const relTokens = (attributes.rel ?? '').toLowerCase().split(/\s+/).filter(Boolean)
    if (!attributes.href || relTokens.length === 0) continue
    // 排除单色 Safari 蒙版和样式预加载标签，避免干扰真实彩色站标。
    if (relTokens.includes('mask-icon') || relTokens.includes('stylesheet') || relTokens.includes('preload') || relTokens.includes('prefetch')) {
      continue
    }
    const isStandardIcon = relTokens.includes('icon')
    const isAppleTouch = relTokens.includes('apple-touch-icon') || relTokens.includes('apple-touch-icon-precomposed')
    const isFluidIcon = relTokens.includes('fluid-icon')
    if (!isStandardIcon && !isAppleTouch && !isFluidIcon) continue

    let resolved: URL
    try { resolved = safeHttpUrl(new URL(attributes.href, pageUrl)) } catch { continue }
    const isSvgHint = isSvgLink(attributes, resolved)
    const size = parseMaxIconSize(attributes.sizes)
    const isPngHint = (attributes.type ?? '').toLowerCase().includes('png') || resolved.pathname.toLowerCase().endsWith('.png')

    let priority = 50
    if (isSvgHint) {
      priority = 100
    } else if (isStandardIcon) {
      if (isPngHint && size >= 32 && size <= 192) priority = 10
      else if (isPngHint) priority = 20
      else if (size >= 32 && size <= 192) priority = 25
      else priority = 30
    } else if (isAppleTouch) {
      priority = 40
    } else if (isFluidIcon) {
      priority = 45
    }

    found.push({ url: resolved, priority, isSvgHint })
  }

  found.sort((a, b) => a.priority - b.priority)
  const bitmaps: URL[] = []
  const svgs: URL[] = []
  const seen = new Set<string>()
  for (const item of found) {
    const key = item.url.toString()
    if (seen.has(key)) continue
    seen.add(key)
    if (item.isSvgHint) svgs.push(item.url)
    else bitmaps.push(item.url)
  }
  return { bitmaps, svgs }
}

function sniffBitmapMime(bytes: Uint8Array): string | null {
  if (bytes.byteLength >= 8
    && bytes[0] === 0x89 && bytes[1] === 0x50 && bytes[2] === 0x4e && bytes[3] === 0x47
    && bytes[4] === 0x0d && bytes[5] === 0x0a && bytes[6] === 0x1a && bytes[7] === 0x0a) {
    return 'image/png'
  }
  if (bytes.byteLength >= 4 && bytes[0] === 0x00 && bytes[1] === 0x00 && bytes[2] === 0x01 && bytes[3] === 0x00) {
    return 'image/x-icon'
  }
  if (bytes.byteLength >= 3 && bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff) {
    return 'image/jpeg'
  }
  if (bytes.byteLength >= 6 && bytes[0] === 0x47 && bytes[1] === 0x49 && bytes[2] === 0x46 && bytes[3] === 0x38) {
    return 'image/gif'
  }
  if (bytes.byteLength >= 12
    && bytes[0] === 0x52 && bytes[1] === 0x49 && bytes[2] === 0x46 && bytes[3] === 0x46
    && bytes[8] === 0x57 && bytes[9] === 0x45 && bytes[10] === 0x42 && bytes[11] === 0x50) {
    return 'image/webp'
  }
  return null
}

function mimeForBitmapIcon(contentType: string, url: URL, bytes: Uint8Array): string | null {
  const normalized: Record<string, string> = {
    'image/png': 'image/png',
    'image/jpeg': 'image/jpeg',
    'image/pjpeg': 'image/jpeg',
    'image/gif': 'image/gif',
    'image/webp': 'image/webp',
    'image/x-icon': 'image/x-icon',
    'image/vnd.microsoft.icon': 'image/vnd.microsoft.icon',
    'image/ico': 'image/x-icon',
    'image/icon': 'image/x-icon',
  }
  const sniffed = sniffBitmapMime(bytes)
  if (normalized[contentType]) return sniffed ?? normalized[contentType]
  if (sniffed) return sniffed
  if (contentType === 'application/octet-stream' && url.pathname.toLowerCase().endsWith('.ico')) return 'image/x-icon'
  return null
}

/** 校验 SVG 文本安全并拒绝脚本与嵌入对象，只返回可安全光栅化的 SVG data URL。 */
function toSafeSvgDataUrl(contentType: string, url: URL, bytes: Uint8Array): string | null {
  const isSvgType = contentType === 'image/svg+xml' || url.pathname.toLowerCase().endsWith('.svg')
  if (!isSvgType || bytes.byteLength === 0) return null
  const text = new TextDecoder().decode(bytes).trim()
  if (!/<svg\b/i.test(text)) return null
  if (/<script\b|<foreignObject\b|javascript:/i.test(text)) return null
  return `data:image/svg+xml;base64,${Buffer.from(text, 'utf8').toString('base64')}`
}

function toDataUrl(bytes: Uint8Array, mime: string): string {
  return `data:${mime};base64,${Buffer.from(bytes).toString('base64')}`
}

function getFallbackInitial(siteUrl: URL): string {
  const hostname = siteUrl.hostname.replace(/^www\./i, '')
  return [...hostname].find((character) => /[\p{L}\p{N}]/u.test(character))?.toLocaleUpperCase() ?? '?'
}

function decodeHtmlEntities(value: string): string {
  return value.replace(/&(#x[\da-f]+|#\d+|amp|lt|gt|quot|apos|nbsp);/gi, (whole, entity: string) => {
    const named: Record<string, string> = { amp: '&', lt: '<', gt: '>', quot: '"', apos: "'", nbsp: ' ' }
    if (entity[0] !== '#') return named[entity.toLowerCase()] ?? whole
    const point = entity[1]?.toLowerCase() === 'x' ? Number.parseInt(entity.slice(2), 16) : Number.parseInt(entity.slice(1), 10)
    return Number.isFinite(point) && point > 0 && point <= 0x10ffff ? String.fromCodePoint(point) : whole
  }).trim().replace(/\s+/g, ' ')
}

function pushUniqueUrls(target: URL[], incoming: URL[]): void {
  const seen = new Set(target.map((item) => item.toString()))
  for (const url of incoming) {
    const key = url.toString()
    if (seen.has(key)) continue
    seen.add(key)
    target.push(url)
  }
}

export async function fetchWebsiteMetadata(siteUrl: URL, options?: FetchWebsiteMetadataOptions): Promise<WebsiteMetadata> {
  const pageUrl = safeHttpUrl(siteUrl)
  const transport = options?.transport ?? await resolveDefaultTransport()
  const lookupHost = options?.lookupHost ?? ((hostname: string) => lookup(hostname, { all: true, verbatim: true }))

  let title: string | undefined
  let resolvedPageUrl = pageUrl
  const bitmapCandidates: URL[] = []
  const svgCandidates: URL[] = []

  try {
    const page = await fetchBounded(pageUrl, {
      maxBytes: MAX_PAGE_BYTES,
      truncateOnLimit: true,
      stopAtHeadEnd: true,
      accept: 'text/html,application/xhtml+xml,*/*;q=0.2',
      transport,
      lookupHost,
    })
    resolvedPageUrl = page.finalUrl
    if (page.contentType.includes('html') || page.contentType === '') {
      const html = new TextDecoder().decode(page.bytes)
      const titleMatch = /<title\b[^>]*>([\s\S]*?)<\/title\s*>/i.exec(html)
      title = titleMatch ? decodeHtmlEntities(titleMatch[1].replace(/<[^>]*>/g, '').slice(0, 300)) || undefined : undefined
      const declared = findDeclaredIcons(html, page.finalUrl)
      pushUniqueUrls(bitmapCandidates, declared.bitmaps)
      pushUniqueUrls(svgCandidates, declared.svgs)
    }
  } catch {
    // 首页不可用时仍尝试根路径 favicon。
  }

  const finalOrigin = new URL('/', resolvedPageUrl)
  pushUniqueUrls(bitmapCandidates, [
    new URL('/favicon.ico', finalOrigin),
    new URL('/apple-touch-icon.png', finalOrigin),
    new URL('/favicon.png', finalOrigin),
  ])
  if (pageUrl.origin !== finalOrigin.origin) {
    pushUniqueUrls(bitmapCandidates, [new URL('/favicon.ico', new URL('/', pageUrl))])
  }

  let svgFallback: string | undefined
  for (const candidate of bitmapCandidates.slice(0, MAX_BITMAP_CANDIDATES)) {
    try {
      const image = await fetchBounded(candidate, {
        maxBytes: MAX_ICON_BYTES,
        truncateOnLimit: false,
        // 优先请求 PNG/ICO/JPEG/GIF，减少 CDN 强转 WebP 导致未安装 WebP WIC 扩展时宿主无法解码的概率。
        accept: 'image/png,image/x-icon,image/jpeg,image/gif,*/*;q=0.2',
        transport,
        lookupHost,
      })
      const mime = mimeForBitmapIcon(image.contentType, image.finalUrl, image.bytes)
      if (mime && image.bytes.byteLength > 0) return { title, favicon: toDataUrl(image.bytes, mime) }
      if (!svgFallback) {
        svgFallback = toSafeSvgDataUrl(image.contentType, image.finalUrl, image.bytes) ?? undefined
      }
    } catch {
      // 单个候选失败不阻塞后续候选和网址保存。
    }
  }

  if (svgFallback) return { title, svgFavicon: svgFallback }

  for (const candidate of svgCandidates.slice(0, MAX_SVG_CANDIDATES)) {
    try {
      const image = await fetchBounded(candidate, {
        maxBytes: MAX_ICON_BYTES,
        truncateOnLimit: false,
        accept: 'image/svg+xml,image/*,*/*;q=0.2',
        transport,
        lookupHost,
      })
      const mime = mimeForBitmapIcon(image.contentType, image.finalUrl, image.bytes)
      if (mime && image.bytes.byteLength > 0) return { title, favicon: toDataUrl(image.bytes, mime) }
      const svg = toSafeSvgDataUrl(image.contentType, image.finalUrl, image.bytes)
      if (svg) return { title, svgFavicon: svg }
    } catch {
      // SVG 兜底失败时保持首字降级。
    }
  }

  return { title }
}

export async function fetchFavicon(siteUrl: URL, options?: FetchWebsiteMetadataOptions): Promise<{ dataUrl?: string; fallbackInitial: string }> {
  const result = await fetchWebsiteMetadata(siteUrl, options)
  return { dataUrl: result.favicon, fallbackInitial: getFallbackInitial(siteUrl) }
}
