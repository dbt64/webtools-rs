import test from 'node:test'
import assert from 'node:assert/strict'
import { mkdir, mkdtemp, readFile, readdir, rm, rmdir, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { DataStore } from './data-store.ts'
import { SecretStoreCore } from './secret-store-core.ts'
import { PluginRegistry } from '../plugins/plugin-registry.ts'
import { ManagedFs } from '../plugins/managed-fs.ts'

async function fixture(t) {
  const dir = await mkdtemp(join(tmpdir(), 'webtools-persistence-'))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const path = join(dir, 'data.json')
  return { dir, path, store: new DataStore(path) }
}

const folder = id => data => {
  data.bookmarkFolders.push({ id, name: id, createdAt: 1 })
  return data
}
const ids = data => data.bookmarkFolders.map(item => item.id)

test('load, failed edits and concurrent updates use the last committed snapshot in order', async t => {
  const { store, path } = await fixture(t)
  await store.load()
  await store.update(folder('original'))
  const first = store.update(folder('one'))
  const reload = store.load()
  const rejected = assert.rejects(store.update(data => {
    folder('discarded')(data)
    throw new Error('cancel')
  }))
  const last = store.update(folder('two'))
  await Promise.all([first, reload, rejected, last])
  assert.deepEqual(ids(await reload), ['original', 'one'])
  assert.deepEqual(ids(store.snapshot()), ['original', 'one', 'two'])
  assert.deepEqual(ids(await new DataStore(path).load()), ['original', 'one', 'two'])
})

test('a corrupt primary restores the previous validated revision and preserves the damaged bytes', async t => {
  const { dir, path, store } = await fixture(t)
  await store.load()
  await store.update(folder('saved'))
  await store.update(folder('later'))
  await writeFile(path, '{bad')
  const recovered = new DataStore(path)
  assert.deepEqual(ids(await recovered.load()), ['saved'])
  const copies = (await readdir(dir)).filter(name => name.startsWith('data.json.corrupt-'))
  assert.equal(copies.length, 1)
  assert.equal(await readFile(join(dir, copies[0]), 'utf8'), '{bad')
  assert.deepEqual(ids(await new DataStore(path).load()), ['saved'])
})

test('invalid primary and backup stop updates until a successful reload', async t => {
  const { path, store } = await fixture(t)
  await store.load()
  await store.update(folder('known'))
  await writeFile(path, '{bad')
  await writeFile(path + '.bak', '{}')
  await assert.rejects(store.load())
  await assert.rejects(store.update(folder('unwanted')))
  assert.deepEqual(ids(store.snapshot()), ['known'])
  assert.equal(await readFile(path, 'utf8'), '{bad')
  assert.equal(await readFile(path + '.bak', 'utf8'), '{}')
  await writeFile(path, JSON.stringify(store.snapshot()))
  await store.load()
  await store.update(folder('retry'))
  assert.deepEqual(ids(store.snapshot()), ['known', 'retry'])
})

test('failed migration keeps original and conflicting legacy backup unchanged', async t => {
  const { path, store } = await fixture(t)
  const v1 = JSON.stringify({ version: 1, webEntries: [], tools: [], bookmarkFolders: [], bookmarks: [], settings: {} })
  await writeFile(path, v1)
  await writeFile(path + '.v1.bak', 'older')
  await assert.rejects(store.load())
  assert.equal(await readFile(path, 'utf8'), v1)
  assert.equal(await readFile(path + '.v1.bak', 'utf8'), 'older')
  await writeFile(path + '.v1.bak', v1)
  assert.equal((await store.load()).version, 2)
  assert.equal(await readFile(path + '.v1.bak', 'utf8'), v1)
})

test('a missing primary can be restored, but unreadable and newer files are left alone', async t => {
  const { path, store } = await fixture(t)
  await store.load()
  await store.update(folder('saved'))
  await store.update(folder('later'))
  await rm(path)
  await mkdir(path)
  await assert.rejects(store.load())
  await assert.rejects(store.update(folder('blocked')))
  await rmdir(path)
  assert.deepEqual(ids(await store.load()), ['saved'])
  await writeFile(path, '{"version":3}')
  await assert.rejects(store.load())
  assert.equal(await readFile(path, 'utf8'), '{"version":3}')
})

test('backup write failure leaves the committed primary and in-memory state untouched', async t => {
  const { path, store } = await fixture(t)
  await store.load()
  const before = await readFile(path)
  await mkdir(path + '.bak')
  await assert.rejects(store.update(folder('rejected')))
  assert.deepEqual(await readFile(path), before)
  assert.deepEqual(ids(store.snapshot()), [])
  await rmdir(path + '.bak')
  await store.update(folder('retry'))
  assert.deepEqual(ids(await new DataStore(path).load()), ['retry'])
})

test('failed primary replacement cleans only its own temp and does not publish a new revision', async t => {
  const { dir, path, store } = await fixture(t)
  await store.load()
  await writeFile(path + '.tmp', 'other writer')
  await rm(path)
  await mkdir(path)
  await assert.rejects(store.update(folder('failed')))
  assert.deepEqual(ids(store.snapshot()), [])
  assert.equal(await readFile(path + '.tmp', 'utf8'), 'other writer')
  assert.deepEqual((await readdir(dir)).filter(name => name.endsWith('.tmp')), ['data.json.tmp'])
  await rmdir(path)
  await store.update(folder('success'))
  assert.deepEqual(ids(await new DataStore(path).load()), ['success'])
})

test('malformed credentials cannot be overwritten and a retry preserves independent keys', async t => {
  const { dir, path } = await fixture(t)
  const secrets = new SecretStoreCore(path, {
    isAvailable: async () => true,
    encrypt: async text => Buffer.from(text).toString('base64'),
    decrypt: async text => Buffer.from(text, 'base64').toString(),
  })
  await writeFile(path, '{invalid')
  await assert.rejects(secrets.setSecret('key-a', 'first'))
  assert.equal(await readFile(path, 'utf8'), '{invalid')
  await writeFile(path, '{}')
  await writeFile(path + '.tmp', 'unrelated')
  await Promise.all([secrets.setSecret('key-a', 'first'), secrets.setSecret('key-b', 'second')])
  assert.equal(await secrets.getSecret('key-a'), 'first')
  assert.equal(await secrets.getSecret('key-b'), 'second')
  assert.equal(await readFile(path + '.tmp', 'utf8'), 'unrelated')
  assert.deepEqual((await readdir(dir)).sort(), ['data.json', 'data.json.tmp'])
})

test('registry read errors cannot trigger package recovery, and corrupt bytes survive a rebuild', async t => {
  const { dir } = await fixture(t)
  const fs = new ManagedFs(dir)
  await fs.initialize()
  const registry = new PluginRegistry(fs)
  assert.equal(await registry.load(), null)
  const failure = Object.assign(new Error('locked'), { code: 'EACCES' })
  const read = t.mock.method(fs, 'read', async () => { throw failure })
  await assert.rejects(registry.load(), error => error === failure)
  read.mock.restore()
  await writeFile(join(dir, 'registry.json'), '{bad')
  const copy = t.mock.method(fs, 'atomicBytes', async () => { throw failure })
  await assert.rejects(registry.load(), error => error === failure)
  copy.mock.restore()
  assert.equal(await readFile(join(dir, 'registry.json'), 'utf8'), '{bad')
  assert.equal(await registry.load(), null)
  await registry.save({ registryVersion: 1, plugins: [] })
  const copies = (await readdir(dir)).filter(name => name.startsWith('registry.json.corrupt-'))
  assert.equal(copies.length, 1)
  assert.equal(await readFile(join(dir, copies[0]), 'utf8'), '{bad')
})
