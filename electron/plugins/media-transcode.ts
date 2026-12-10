import { spawn } from 'node:child_process'
import { rename, rm } from 'node:fs/promises'
import { dirname, join, resolve } from 'node:path'
import { randomUUID } from 'node:crypto'
import { BridgeWireError } from 'webtools-plugin-sdk/internal/web/protocol.mjs'
import type { MediaTranscode } from 'webtools-plugin-sdk/internal/web/capability-methods.mjs'

let ffmpegPathPromise: Promise<string | null> | null = null
/** 按需解析 ffmpeg 可执行文件路径，避免在主进程冷启动阶段同步引入 ffmpeg-static。 */
function resolveFfmpegPath(): Promise<string | null> {
  return ffmpegPathPromise ??= import('ffmpeg-static').then(mod => (typeof mod.default === 'string' ? mod.default : null))
}

/** Write a sibling temporary file; failed/cancelled jobs never replace an existing destination. */
export async function transcodeMedia(input: MediaTranscode, destination: string, signal: AbortSignal): Promise<{ path: string }> {
  if (signal.aborted) throw new BridgeWireError('CANCELLED')
  const ffmpeg = await resolveFfmpegPath()
  if (signal.aborted) throw new BridgeWireError('CANCELLED')
  if (!ffmpeg) throw new BridgeWireError('NOT_AVAILABLE')
  if (resolve(input.inputPath).toLowerCase() === resolve(destination).toLowerCase()) throw new BridgeWireError('INVALID_REQUEST')
  const executablePath = ffmpeg
  const temporary = join(dirname(destination), `.webtools-${randomUUID()}.${input.format}`)
  const codecs: Record<MediaTranscode['format'], string[]> = {
    wav: ['-vn', '-c:a', 'pcm_s16le'], mp3: ['-vn', '-c:a', 'libmp3lame', '-q:a', '2'],
    mp4: ['-c:v', 'libx264', '-pix_fmt', 'yuv420p', '-c:a', 'aac', '-movflags', '+faststart'],
    webm: ['-c:v', 'libvpx-vp9', '-deadline', 'realtime', '-cpu-used', '6', '-c:a', 'libopus'],
  }
  try {
    await new Promise<void>((accept, reject) => {
      // electron-builder unpacks the executable; never execute a shell command from plugin text.
      const executable = executablePath.replace(/app\.asar([\\/])/u, 'app.asar.unpacked$1')
      const child = spawn(executable, ['-nostdin', '-hide_banner', '-loglevel', 'error', '-y', '-i', input.inputPath, ...codecs[input.format], temporary], { windowsHide: true, stdio: ['ignore', 'ignore', 'pipe'] })
      let detail = ''; let timedOut = false
      child.stderr.on('data', data => { detail = (detail + String(data)).slice(-4096) })
      const abort = () => child.kill()
      const timer = setTimeout(() => { timedOut = true; child.kill() }, 120000)
      signal.addEventListener('abort', abort, { once: true })
      if (signal.aborted) child.kill()
      const cleanup = () => { clearTimeout(timer); signal.removeEventListener('abort', abort) }
      child.once('error', error => { cleanup(); reject(error) })
      child.once('close', code => {
        cleanup()
        if (signal.aborted) reject(new BridgeWireError('CANCELLED'))
        else if (timedOut) reject(new BridgeWireError('TIMEOUT'))
        else if (code !== 0) reject(new Error(detail || 'Media conversion failed'))
        else accept()
      })
    })
    if (signal.aborted) throw new BridgeWireError('CANCELLED')
    await rename(temporary, destination)
    return { path: destination }
  } finally { await rm(temporary, { force: true }) }
}
