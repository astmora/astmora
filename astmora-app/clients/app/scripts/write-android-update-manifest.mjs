import { createHash } from 'node:crypto'
import { createReadStream } from 'node:fs'
import { readFile, stat, writeFile } from 'node:fs/promises'

const apk = new URL(
  '../android/app/build/outputs/apk/debug/app-debug.apk',
  import.meta.url,
)
const output = new URL(
  '../android/app/build/outputs/apk/debug/app-debug.apk.json',
  import.meta.url,
)
const state = JSON.parse(
  await readFile(new URL('../android/version-state.json', import.meta.url), 'utf8'),
)
const now = new Date()
const versionDay = `${now.getFullYear()}${String(now.getMonth() + 1).padStart(2, '0')}${String(
  now.getDate(),
).padStart(2, '0')}`
const versionSequence = state.day === versionDay ? state.sequence : 1
if (!/^\d{8}$/.test(versionDay) || !Number.isInteger(versionSequence)) {
  throw new Error('Android 版本状态不对')
}
if (versionSequence < 1 || versionSequence > 99) {
  throw new Error('Android 版本序号不对')
}

const hash = createHash('sha256')
for await (const chunk of createReadStream(apk)) hash.update(chunk)

const manifest = {
  version_code: Number(`${versionDay}${String(versionSequence).padStart(2, '0')}`),
  version_name: `1.0.${versionDay}.${versionSequence}`,
  sha256: hash.digest('hex'),
  size: (await stat(apk)).size,
  url: '/install/astmora.apk',
  generated_at: new Date().toISOString(),
}

await writeFile(output, `${JSON.stringify(manifest, null, 2)}\n`)
