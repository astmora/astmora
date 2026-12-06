import { readFile, writeFile } from 'node:fs/promises'

const file = new URL('../android/version-state.json', import.meta.url)
const day = new Date()
  .toLocaleDateString('en-CA', { timeZone: 'Asia/Shanghai' })
  .replaceAll('-', '')
let sequence = 1

try {
  const state = JSON.parse(await readFile(file, 'utf8'))
  if (state.day === day && Number.isInteger(state.sequence)) sequence = state.sequence + 1
} catch (error) {
  if (error.code !== 'ENOENT') throw error
}

if (sequence < 1 || sequence > 99) {
  throw new Error(`当日 Android 构建序号必须在 1..99：${sequence}`)
}

await writeFile(file, `${JSON.stringify({ day, sequence }, null, 2)}\n`)
