import type { ValidatedManifest } from './manifest.ts'
import type { validatePackageV2 as validatePackageV2Core, validatePackageV2ForRuntime as validatePackageV2RuntimeCore } from 'webtools-plugin-sdk/internal/runtime/package-v2.mjs'
import type { ValidatedPackageV3, ValidatedPackageV3ForRuntime } from 'webtools-plugin-sdk/internal/runtime-v3/package-v3.mjs'
import { RESERVED_WEB_FEATURE_IDENTITIES } from './reserved-web-feature-identities.ts'
import type { ValidatedWebPackageSnapshot } from './validated-web-package-snapshot.ts'
import { createValidatedPluginPackageSnapshotV3, isValidatedPluginPackageSnapshotV3, type ValidatedPluginPackageSnapshotV3 } from './validated-plugin-package-snapshot.ts'
import { fail } from './errors.ts'

let packageV1ModulePromise: Promise<typeof import('webtools-plugin-sdk/internal/runtime/package-v1.mjs')> | null = null
let packageV2ModulePromise: Promise<typeof import('webtools-plugin-sdk/internal/runtime/package-v2.mjs')> | null = null
let manifestV2ModulePromise: Promise<typeof import('webtools-plugin-sdk/internal/runtime/manifest-v2.mjs')> | null = null
let manifestV3ModulePromise: Promise<typeof import('webtools-plugin-sdk/internal/runtime-v3/manifest-v3.mjs')> | null = null
let packageV3ModulePromise: Promise<typeof import('webtools-plugin-sdk/internal/runtime-v3/package-v3.mjs')> | null = null

/** 按需加载插件归档校验器与 ZIP 依赖，避免主进程冷启动阶段同步加载 yauzl。 */
function loadPackageV1Module() { return packageV1ModulePromise ??= import('webtools-plugin-sdk/internal/runtime/package-v1.mjs') }
function loadPackageV2Module() { return packageV2ModulePromise ??= import('webtools-plugin-sdk/internal/runtime/package-v2.mjs') }
function loadManifestV2Module() { return manifestV2ModulePromise ??= import('webtools-plugin-sdk/internal/runtime/manifest-v2.mjs') }
function loadManifestV3Module() { return manifestV3ModulePromise ??= import('webtools-plugin-sdk/internal/runtime-v3/manifest-v3.mjs') }
function loadPackageV3Module() { return packageV3ModulePromise ??= import('webtools-plugin-sdk/internal/runtime-v3/package-v3.mjs') }

export interface ValidatedPackage { manifest: ValidatedManifest; hash: string; bytes: Buffer; assets: Map<string, Buffer> }
export type ValidatedPackageV2 = Awaited<ReturnType<typeof validatePackageV2Core>>
export type ValidatedRuntimePackageV3 = ValidatedPackageV3ForRuntime & { readonly snapshot: ValidatedPluginPackageSnapshotV3 }
export type IncomingPackage = { kind: 'v1'; package: ValidatedPackage } | { kind: 'v2'; package: ValidatedPackageV2 } | { kind: 'v3'; package: ValidatedRuntimePackageV3 }
export type ValidatedPluginRuntimeSnapshot = ValidatedWebPackageSnapshot | ValidatedPluginPackageSnapshotV3

type RuntimeResource = Readonly<{ canonicalPath: string; mimeType: string; size: number; bytes: Buffer }>
const runtimeSnapshotResources = new WeakMap<ValidatedWebPackageSnapshot, ReadonlyMap<string, RuntimeResource>>()
const runtimeSnapshots = new WeakSet<object>()

function createRuntimeSnapshot(validated: Awaited<ReturnType<typeof validatePackageV2RuntimeCore>>): ValidatedWebPackageSnapshot {
  const resources = new Map<string, RuntimeResource>()
  const inventory = validated.resources.map(resource => {
    const owned = Object.freeze({
      canonicalPath: resource.canonicalPath,
      mimeType: resource.mimeType,
      size: resource.size,
      bytes: Buffer.from(resource.bytes),
    })
    resources.set(owned.canonicalPath, owned)
    return Object.freeze({ canonicalPath: owned.canonicalPath, mimeType: owned.mimeType, size: owned.size })
  })
  let snapshot: ValidatedWebPackageSnapshot
  snapshot = Object.freeze({
    manifest: validated.manifest,
    packageHash: validated.hash,
    archiveSize: validated.size,
    expandedSize: validated.expandedSize,
    networkRuntimeSupport: validated.networkRuntimeSupport,
    inventory: Object.freeze(inventory),
    getResource(canonicalPath: string) {
      const resource = runtimeSnapshotResources.get(snapshot)?.get(canonicalPath)
      return resource ? Object.freeze({ ...resource, bytes: Buffer.from(resource.bytes) }) : undefined
    },
  })
  runtimeSnapshotResources.set(snapshot, resources)
  runtimeSnapshots.add(snapshot)
  return snapshot
}

export function isValidatedWebPackageSnapshot(value: unknown): value is ValidatedWebPackageSnapshot {
  return value !== null && typeof value === 'object' && runtimeSnapshots.has(value)
}

export async function validatePackage(source: Uint8Array, hostVersion: string, pngDecoder?: (bytes: Buffer) => boolean): Promise<ValidatedPackage> {
  try {
    const { validatePackageV1 } = await loadPackageV1Module()
    return await validatePackageV1(source, hostVersion, pngDecoder) as unknown as ValidatedPackage
  }
  catch (error) {
    const code = error && typeof error === 'object' && 'code' in error ? error.code : undefined
    if (code === 'INCOMPATIBLE_PLUGIN' || code === 'INVALID_MANIFEST') return fail(code)
    return fail('INVALID_PACKAGE')
  }
}

export async function validatePackageV2(source: Uint8Array, hostVersion: string): Promise<ValidatedPackageV2> {
  const [{ validatePackageV2: validatePackageV2Core }, { ManifestV2ValidationError }] = await Promise.all([loadPackageV2Module(), loadManifestV2Module()])
  try { return await validatePackageV2Core(source, hostVersion, RESERVED_WEB_FEATURE_IDENTITIES) }
  catch (error) {
    if (error instanceof ManifestV2ValidationError) return fail(error.code)
    return fail('UNSAFE_ARCHIVE')
  }
}

function runtimeCompatibility() {
  return { platform: process.platform, architecture: process.arch, nodeAbi: process.versions.modules }
}

async function validateMcpToolSchemas(manifest: ValidatedPackageV3['manifest']): Promise<void> {
  const tools = manifest.features.flatMap(feature => feature.mcpTool ? [feature.mcpTool] : [])
  if (!tools.length) return
  const [{ compileToolSchema }, { ManifestV3ValidationError }] = await Promise.all([import('./mcp-tool-schema.ts'), loadManifestV3Module()])
  for (const tool of tools) {
    try {
      compileToolSchema(tool.inputSchema)
      if (tool.outputSchema) compileToolSchema(tool.outputSchema)
    } catch { throw new ManifestV3ValidationError('INVALID_FIELD') }
  }
}

export async function validatePackageV3(source: Uint8Array, hostVersion: string): Promise<ValidatedPackageV3> {
  const [{ validatePackageV3: validatePackageV3Core }, { ManifestV3ValidationError }] = await Promise.all([loadPackageV3Module(), loadManifestV3Module()])
  try {
    const validated = await validatePackageV3Core(source, hostVersion, runtimeCompatibility())
    await validateMcpToolSchemas(validated.manifest)
    return validated
  }
  catch (error) {
    if (error instanceof ManifestV3ValidationError) return fail(error.code)
    return fail('UNSAFE_ARCHIVE')
  }
}

export async function validatePackageV3ForRuntime(source: Uint8Array, hostVersion: string): Promise<ValidatedRuntimePackageV3> {
  const [{ validatePackageV3ForRuntime: validatePackageV3RuntimeCore }, { ManifestV3ValidationError }] = await Promise.all([loadPackageV3Module(), loadManifestV3Module()])
  try {
    const validated = await validatePackageV3RuntimeCore(source, hostVersion, runtimeCompatibility())
    await validateMcpToolSchemas(validated.manifest)
    const snapshot = createValidatedPluginPackageSnapshotV3(validated)
    return Object.freeze({ ...validated, snapshot })
  }
  catch (error) {
    if (error instanceof ManifestV3ValidationError) return fail(error.code)
    return fail('UNSAFE_ARCHIVE')
  }
}

export function isValidatedPluginRuntimeSnapshot(value: unknown): value is ValidatedPluginRuntimeSnapshot {
  return isValidatedPluginPackageSnapshotV3(value) || isValidatedWebPackageSnapshot(value)
}

/** Internal runtime prerequisite: validated resource bytes are retained from the same authoritative ZIP pass. */
export async function validateWebPackageForRuntime(source: Uint8Array, hostVersion: string): Promise<ValidatedWebPackageSnapshot> {
  const [{ validatePackageV2ForRuntime: validatePackageV2RuntimeCore }, { ManifestV2ValidationError }] = await Promise.all([loadPackageV2Module(), loadManifestV2Module()])
  try {
    const validated = await validatePackageV2RuntimeCore(source, hostVersion, RESERVED_WEB_FEATURE_IDENTITIES)
    return createRuntimeSnapshot(validated)
  } catch (error) {
    if (error instanceof ManifestV2ValidationError) return fail(error.code)
    return fail('UNSAFE_ARCHIVE')
  }
}

/** Version routing for user-selected installs; v1 keeps its existing validator and v2 never falls back. */
export async function validateIncomingPackage(source: Uint8Array, hostVersion: string, pngDecoder?: (bytes: Buffer) => boolean): Promise<IncomingPackage> {
  const [{ readIncomingManifestVersion }, { ManifestV2ValidationError }, { ManifestV3ValidationError }] = await Promise.all([loadPackageV3Module(), loadManifestV2Module(), loadManifestV3Module()])
  let manifestVersion: number
  try { manifestVersion = await readIncomingManifestVersion(source) }
  catch (error) {
    if (error instanceof ManifestV2ValidationError || error instanceof ManifestV3ValidationError) return fail(error.code)
    return fail('UNSAFE_ARCHIVE')
  }
  if (manifestVersion === 1) return { kind: 'v1', package: await validatePackage(source, hostVersion, pngDecoder) }
  if (manifestVersion === 2) return { kind: 'v2', package: await validatePackageV2(source, hostVersion) }
  if (manifestVersion === 3) return { kind: 'v3', package: await validatePackageV3ForRuntime(source, hostVersion) }
  return fail('UNSUPPORTED_MANIFEST_VERSION')
}
