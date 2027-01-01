import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

const cardSource = readFileSync(
  new URL('./src/components/compute-share-card.tsx', import.meta.url),
  'utf8',
)
const apiSource = readFileSync(new URL('./src/api/llm.ts', import.meta.url), 'utf8')

test('ComputeShareCard uses add-share drawer + per-record list with key and enable/disable controls', () => {
  assert.match(cardSource, /新增分享/)
  assert.match(cardSource, /创建并生成密钥/)
  assert.match(cardSource, /aria-label="我的算力分享列表"/)
  assert.match(cardSource, /toggleRecordEnabled/)
  assert.match(cardSource, /record\.enabled \? '停用' : '启用'/)
  assert.match(cardSource, /copyRecordKey/)
  assert.match(cardSource, /rotateKey/)
  assert.match(cardSource, /removeRecord/)
  assert.doesNotMatch(cardSource, /保存开放列表/)
  assert.doesNotMatch(cardSource, /关闭分享/)
})

test('api.ts exposes per-record CRUD endpoints for compute sharing', () => {
  assert.match(apiSource, /export async function createComputeShareRecord/)
  assert.match(apiSource, /export async function updateComputeShareRecord/)
  assert.match(apiSource, /export async function rotateComputeShareRecordKey/)
  assert.match(apiSource, /export async function deleteComputeShareRecord/)
  assert.match(apiSource, /\/api\/compute-share\/records/)
})
