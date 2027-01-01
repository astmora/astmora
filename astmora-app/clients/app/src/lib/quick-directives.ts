export type QuickDirectiveKind = 'reply' | 'open-changes'
export type QuickDirectiveTone = 'primary' | 'secondary'

export type QuickDirective = {
  id: string
  label: string
  reply?: string
  kind: QuickDirectiveKind
  tone: QuickDirectiveTone
}

const ACTION_CARD_FENCE_RE = /```action-card\b/i

const SCHEDULE_OR_DISPATCH_RE =
  /(?:跟我说一声.{0,12}(?:安排|处理|执行|排期)|我就安排下去|要不要.{0,10}(?:排期|安排|处理|推进)|要(?:是)?想处理.{0,12}(?:说一声|告诉我)|同意的话我就|要现在安排吗)/

const PATCH_OR_DIFF_RE =
  /(?:补丁已在.{0,16}生效|主线和远端都没动|主线没动|尚未合并|已修复.{0,24}(?:未推送|未合并|待验收)|要不要(?:合并|提交|推送))/

const PENDING_CONFIRM_RE =
  /(?:留着待确认|等你确认|等你拍板|待你(?:确认|拍板|决定)|拿不准的我先留着)/

const CONTINUE_PROMPT_RE =
  /(?:是否需要(?:我)?继续|要不要(?:我)?继续|需要我接着|要继续(?:处理|排查|推进)吗|是否继续执行)/

/**
 * Conservatively extracts 1-click executive directive chips from the latest
 * assistant message when it clearly invites a decision, patch review, or next step.
 * Returns an empty array for plain informational messages or when an explicit
 * `action-card` block is already present.
 */
export function extractQuickDirectives(text: string): QuickDirective[] {
  const clean = text.trim()
  if (clean.length < 12) return []
  if (ACTION_CARD_FENCE_RE.test(clean)) return []

  const results: QuickDirective[] = []
  const seen = new Set<string>()
  const push = (item: QuickDirective) => {
    if (results.length >= 3 || seen.has(item.id) || seen.has(item.label)) return
    seen.add(item.id)
    seen.add(item.label)
    results.push(item)
  }

  if (PATCH_OR_DIFF_RE.test(clean)) {
    push({
      id: 'open-changes',
      label: '查看改动 Diff',
      kind: 'open-changes',
      tone: 'primary',
    })
    push({
      id: 'verify-patch',
      label: '跑回归验证',
      reply: '跑一遍回归测试，确认没有副作用。',
      kind: 'reply',
      tone: 'secondary',
    })
    push({
      id: 'merge-patch',
      label: '合并到主线',
      reply: '验证没问题的话，帮我整理合并到主线。',
      kind: 'reply',
      tone: 'secondary',
    })
    return results
  }

  if (SCHEDULE_OR_DISPATCH_RE.test(clean)) {
    push({
      id: 'dispatch-now',
      label: '按建议安排下去',
      reply: '好，按你的建议安排下去。',
      kind: 'reply',
      tone: 'primary',
    })
    push({
      id: 'review-details',
      label: '先看具体方案',
      reply: '先列出具体方案和影响范围，我确认后再动。',
      kind: 'reply',
      tone: 'secondary',
    })
    push({
      id: 'defer-later',
      label: '暂缓处理',
      reply: '先放着，暂不处理。',
      kind: 'reply',
      tone: 'secondary',
    })
    return results
  }

  if (PENDING_CONFIRM_RE.test(clean)) {
    push({
      id: 'list-pending',
      label: '列出待确认项',
      reply: '把待确认的事项按优先级列给我拍板。',
      kind: 'reply',
      tone: 'primary',
    })
    push({
      id: 'ack-later',
      label: '知道了，稍后再看',
      reply: '知道了，先记在待办里，我稍后再看。',
      kind: 'reply',
      tone: 'secondary',
    })
    return results
  }

  if (CONTINUE_PROMPT_RE.test(clean)) {
    push({
      id: 'continue-now',
      label: '继续执行',
      reply: '继续执行。',
      kind: 'reply',
      tone: 'primary',
    })
    push({
      id: 'pause-here',
      label: '先暂停一下',
      reply: '先暂停一下，我补充一点要求。',
      kind: 'reply',
      tone: 'secondary',
    })
    return results
  }

  return results
}
