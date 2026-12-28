import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'
import ts from 'typescript'

const ROOT_DIR = path.dirname(fileURLToPath(import.meta.url))
const SRC_DIR = path.join(ROOT_DIR, 'src')
const HOOK_RE = /^use[A-Z]/

function walkFiles(dir, out = []) {
  for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, ent.name)
    if (ent.isDirectory()) walkFiles(full, out)
    else if (full.endsWith('.tsx') || full.endsWith('.ts')) out.push(full)
  }
  return out
}

function isHookCall(node) {
  if (!ts.isCallExpression(node)) return false
  const expr = node.expression
  if (ts.isIdentifier(expr)) return HOOK_RE.test(expr.text)
  if (ts.isPropertyAccessExpression(expr)) return HOOK_RE.test(expr.name.text)
  return false
}

function containsReturn(node) {
  if (ts.isFunctionLike(node)) return false
  if (ts.isReturnStatement(node)) return true
  let found = false
  ts.forEachChild(node, (child) => {
    if (containsReturn(child)) found = true
  })
  return found
}

test('React Rule of Hooks: 禁止在组件/Hook 函数的提前 return 或条件分支中调用 Hooks（防止 React #300/#310）', () => {
  const violations = []

  for (const filePath of walkFiles(SRC_DIR)) {
    const src = fs.readFileSync(filePath, 'utf8')
    const sf = ts.createSourceFile(
      filePath,
      src,
      ts.ScriptTarget.Latest,
      true,
      filePath.endsWith('.tsx') ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
    )
    const rel = path.relative(ROOT_DIR, filePath)
    const lineOf = (node) => sf.getLineAndCharacterOfPosition(node.getStart(sf)).line + 1

    function checkBlock(block, label) {
      let sawEarlyReturnLine = null
      for (const stmt of block.statements) {
        function scan(node, inConditional) {
          if (ts.isFunctionLike(node)) return
          if (isHookCall(node)) {
            const name = node.expression.getText(sf)
            if (inConditional) {
              violations.push(`${rel}:${lineOf(node)} (${label}) 条件分支中调用 Hook: ${name}`)
            } else if (sawEarlyReturnLine !== null) {
              violations.push(
                `${rel}:${lineOf(node)} (${label}) 在第 ${sawEarlyReturnLine} 行提前 return 之后调用 Hook: ${name}`,
              )
            }
          }
          const isShortCircuit =
            ts.isBinaryExpression(node) &&
            (node.operatorToken.kind === ts.SyntaxKind.AmpersandAmpersandToken ||
              node.operatorToken.kind === ts.SyntaxKind.BarBarToken ||
              node.operatorToken.kind === ts.SyntaxKind.QuestionQuestionToken)
          const nextCond =
            inConditional ||
            ts.isIfStatement(node) ||
            ts.isConditionalExpression(node) ||
            ts.isForStatement(node) ||
            ts.isForOfStatement(node) ||
            ts.isForInStatement(node) ||
            ts.isWhileStatement(node) ||
            ts.isDoStatement(node) ||
            ts.isSwitchStatement(node)
          ts.forEachChild(node, (child) => {
            if (isShortCircuit) {
              scan(child, child === node.right ? true : inConditional)
            } else if (ts.isConditionalExpression(node)) {
              scan(child, child === node.condition ? inConditional : true)
            } else if (ts.isIfStatement(node)) {
              scan(child, child === node.expression ? inConditional : true)
            } else {
              scan(child, nextCond)
            }
          })
        }
        scan(stmt, false)
        if (sawEarlyReturnLine === null && containsReturn(stmt)) {
          sawEarlyReturnLine = lineOf(stmt)
        }
      }
    }

    function visit(node) {
      if (ts.isFunctionLike(node) && node.body && ts.isBlock(node.body)) {
        const label = node.name ? node.name.getText(sf) : `anon@${lineOf(node)}`
        checkBlock(node.body, label)
      }
      ts.forEachChild(node, visit)
    }

    visit(sf)
  }

  assert.deepEqual(violations, [])
})
