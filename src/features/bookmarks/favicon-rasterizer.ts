const RASTERIZED_ICON_SIZE = 64
const RASTERIZE_TIMEOUT_MS = 3000

/** 将 SVG 或 WebP data URL 在离屏画布统一光栅化为 PNG，确保 Manager 与 Windows WIC 宿主稳定显示。 */
export async function rasterizeToPngDataUrl(dataUrl: string): Promise<string | undefined> {
  if (!/^data:image\/(?:svg\+xml|webp);base64,/i.test(dataUrl) || typeof document === 'undefined' || typeof Image === 'undefined') {
    return undefined
  }
  return new Promise<string | undefined>((resolve) => {
    let settled = false
    const finish = (value: string | undefined): void => {
      if (settled) return
      settled = true
      clearTimeout(timer)
      resolve(value)
    }
    const timer = setTimeout(() => finish(undefined), RASTERIZE_TIMEOUT_MS)
    const image = new Image()
    image.onload = () => {
      try {
        const canvas = document.createElement('canvas')
        canvas.width = RASTERIZED_ICON_SIZE
        canvas.height = RASTERIZED_ICON_SIZE
        const context = canvas.getContext('2d')
        if (!context) {
          finish(undefined)
          return
        }
        const naturalWidth = image.naturalWidth || RASTERIZED_ICON_SIZE
        const naturalHeight = image.naturalHeight || RASTERIZED_ICON_SIZE
        const scale = Math.min(RASTERIZED_ICON_SIZE / naturalWidth, RASTERIZED_ICON_SIZE / naturalHeight)
        const drawWidth = Math.max(1, Math.round(naturalWidth * scale))
        const drawHeight = Math.max(1, Math.round(naturalHeight * scale))
        const offsetX = Math.floor((RASTERIZED_ICON_SIZE - drawWidth) / 2)
        const offsetY = Math.floor((RASTERIZED_ICON_SIZE - drawHeight) / 2)
        context.clearRect(0, 0, RASTERIZED_ICON_SIZE, RASTERIZED_ICON_SIZE)
        context.drawImage(image, offsetX, offsetY, drawWidth, drawHeight)
        const pngDataUrl = canvas.toDataURL('image/png')
        finish(pngDataUrl.startsWith('data:image/png;base64,') ? pngDataUrl : undefined)
      } catch {
        finish(undefined)
      }
    }
    image.onerror = () => finish(undefined)
    image.src = dataUrl
  })
}

/** 从元数据响应中解析可落盘的位图 data URL，SVG 与 WebP 均优先转为通用 PNG。 */
export async function resolveFaviconDataUrl(metadata: { favicon?: string; svgFavicon?: string }): Promise<string | undefined> {
  if (metadata.favicon) {
    if (/^data:image\/webp;base64,/i.test(metadata.favicon)) {
      return (await rasterizeToPngDataUrl(metadata.favicon)) ?? metadata.favicon
    }
    return metadata.favicon
  }
  if (metadata.svgFavicon) return rasterizeToPngDataUrl(metadata.svgFavicon)
  return undefined
}
