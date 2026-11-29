// Validate the desktop runtime against the installed webtools-plugin-sdk package.
import { readFile } from 'node:fs/promises'
const root = new URL('../', import.meta.url)
const read = async p => JSON.parse(await readFile(new URL(p, root), 'utf8'))
const sdk = JSON.parse(await readFile(new URL(import.meta.resolve('webtools-plugin-sdk/package.json')), 'utf8'))
const target = JSON.parse(await readFile(new URL(import.meta.resolve('webtools-plugin-sdk/runtime-target.json')), 'utf8'))
const product = await read('package.json')
if (target.productVersion !== product.version) throw Error('Runtime target product version drift')
const installedElectron = await read('node_modules/electron/package.json')
if (target.electronVersion !== installedElectron.version) throw Error('Runtime target Electron version drift')
console.log(`Plugin toolchain ${sdk.version}: SDK and runtime target agree`)
