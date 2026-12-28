import * as THREE from 'three'
import type { WorldBounds, WorldSnapshot } from '@/lib/world-scene-model'
import type { WorldSkyStyle } from '@/lib/world-themes'

// The cutaway includes a service aisle behind the desks and a glazed facade.
export function interiorBounds(bounds: WorldBounds) {
  const width = bounds.spanX + 1.8
  const back = bounds.minZ - 0.45
  const front = bounds.maxZ + 1.25
  return { width, back, front, depth: front - back, x: bounds.centerX, z: (front + back) / 2 }
}

export function wallScreenPose(snapshot: WorldSnapshot, bounds: WorldBounds) {
  const { x, back } = interiorBounds(bounds)
  const center = snapshot.rooms.find((r) => r.isHub || r.id === 'hub-core')?.x ?? x
  return { x: center, y: 2.02, z: back + 0.42, width: 4.66, height: 1.98 }
}

function truncateText(ctx: CanvasRenderingContext2D, text: string, maxWidth: number): string {
  if (!text) return ''
  if (ctx.measureText(text).width <= maxWidth) return text
  let end = text.length
  while (end > 1 && ctx.measureText(`${text.slice(0, end)}…`).width > maxWidth) {
    end -= 1
  }
  return `${text.slice(0, Math.max(1, end))}…`
}

function fillRoundRect(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  w: number,
  h: number,
  r: number,
) {
  const radius = Math.min(r, w / 2, h / 2)
  ctx.beginPath()
  ctx.moveTo(x + radius, y)
  ctx.arcTo(x + w, y, x + w, y + h, radius)
  ctx.arcTo(x + w, y + h, x, y + h, radius)
  ctx.arcTo(x, y + h, x, y, radius)
  ctx.arcTo(x, y, x + w, y, radius)
  ctx.closePath()
}

function statusRank(status: WorldSnapshot['workers'][number]['status']): number {
  if (status === 'approval') return 0
  if (status === 'error') return 1
  if (status === 'working') return 2
  return 3
}

export function wallScreenDigest(snapshot: WorldSnapshot, day: boolean, hovered: boolean): string {
  const t = snapshot.telemetry
  const workers = snapshot.workers
    .filter((w) => w.status !== 'idle' || w.isHubCommander)
    .sort((a, b) => statusRank(a.status) - statusRank(b.status))
    .slice(0, 8)
    .map((w) => [w.key, w.name, w.status, w.taskTitle, w.liveTool ?? '', w.approval?.title ?? '', w.projectSlug])
  const tasks = (snapshot.tasks ?? [])
    .slice(0, 6)
    .map((task) => [task.id, task.code, task.status, task.approvalState ?? '', task.ownerName, task.title])
  const rooms = snapshot.rooms
    .slice(0, 6)
    .map((r) => [r.id, r.name, r.workerCount, r.workingCount, r.approvalCount, r.openIssues])
  const feed = snapshot.feed.slice(0, 5).map((f) => [f.id, f.actor, f.text, f.tone])
  return JSON.stringify([day, hovered, snapshot.mode, t, workers, tasks, rooms, feed])
}

export function paintWallScreen(
  ctx: CanvasRenderingContext2D,
  snapshot: WorldSnapshot,
  day: boolean,
  hovered: boolean,
) {
  const W = ctx.canvas.width
  const H = ctx.canvas.height

  // Deep anti-glare obsidian glass OLED surface (high contrast in both day and night)
  const bg = ctx.createLinearGradient(0, 0, W, H)
  bg.addColorStop(0, day ? '#111824' : '#090e18')
  bg.addColorStop(0.55, day ? '#162030' : '#0d1524')
  bg.addColorStop(1, day ? '#121926' : '#080d16')
  ctx.fillStyle = bg
  ctx.fillRect(0, 0, W, H)

  // Subtle architectural micro-grid sheen
  ctx.strokeStyle = 'rgba(255, 240, 210, 0.035)'
  ctx.lineWidth = 1
  for (let gx = 48; gx < W; gx += 64) {
    ctx.beginPath()
    ctx.moveTo(gx, 88)
    ctx.lineTo(gx, H - 20)
    ctx.stroke()
  }

  // Crisp brushed-brass hairline perimeter border (brightens on hover)
  ctx.strokeStyle = hovered ? 'rgba(245, 204, 122, 0.92)' : 'rgba(207, 162, 93, 0.45)'
  ctx.lineWidth = hovered ? 5 : 3
  ctx.strokeRect(4, 4, W - 8, H - 8)

  // Top status header bar
  ctx.fillStyle = 'rgba(255, 255, 255, 0.04)'
  ctx.fillRect(4, 4, W - 8, 82)
  ctx.fillStyle = 'rgba(207, 162, 93, 0.28)'
  ctx.fillRect(24, 85, W - 48, 2)

  const tel = snapshot.telemetry
  const accentDot = tel.approvalCount > 0 ? '#f59e0b' : tel.workingCount > 0 ? '#10b981' : '#38bdf8'
  ctx.fillStyle = accentDot
  ctx.beginPath()
  ctx.arc(44, 45, 9, 0, Math.PI * 2)
  ctx.fill()

  ctx.textBaseline = 'middle'
  ctx.textAlign = 'left'
  ctx.fillStyle = '#f8fafc'
  ctx.font = '700 30px "Inter", "SF Pro Display", system-ui, sans-serif'
  ctx.fillText('任务态势大屏', 66, 46)

  // Mode pill
  const modeLabel = snapshot.mode === 'demo' ? 'DEMO 演示' : 'LIVE 实时'
  fillRoundRect(ctx, 266, 26, 134, 38, 10)
  ctx.fillStyle = snapshot.mode === 'demo' ? 'rgba(148,163,184,0.18)' : 'rgba(16,185,129,0.2)'
  ctx.fill()
  ctx.fillStyle = snapshot.mode === 'demo' ? '#cbd5e1' : '#6ee7b7'
  ctx.font = '600 18px ui-monospace, SFMono-Regular, Menlo, monospace'
  ctx.textAlign = 'center'
  ctx.fillText(modeLabel, 266 + 67, 46)

  // Right KPI pills in header
  const kpis: Array<{ label: string; value: string; color: string; bg: string }> = [
    {
      label: '工作中',
      value: String(tel.workingCount),
      color: '#6ee7b7',
      bg: 'rgba(16, 185, 129, 0.16)',
    },
    {
      label: '待审批',
      value: String(tel.approvalCount),
      color: tel.approvalCount > 0 ? '#fcd34d' : '#94a3b8',
      bg: tel.approvalCount > 0 ? 'rgba(245, 158, 11, 0.22)' : 'rgba(148, 163, 184, 0.12)',
    },
    {
      label: '工位',
      value: String(tel.totalWorkers),
      color: '#e2e8f0',
      bg: 'rgba(148, 163, 184, 0.14)',
    },
    {
      label: '节点',
      value: `${tel.onlineDevices}/${Math.max(tel.totalDevices, tel.onlineDevices)}`,
      color: '#93c5fd',
      bg: 'rgba(56, 189, 248, 0.14)',
    },
  ]
  let kpiRight = W - 28
  for (let i = kpis.length - 1; i >= 0; i--) {
    const kpi = kpis[i]
    const pw = 166
    const px = kpiRight - pw
    fillRoundRect(ctx, px, 22, pw, 46, 10)
    ctx.fillStyle = kpi.bg
    ctx.fill()
    ctx.textAlign = 'left'
    ctx.fillStyle = '#94a3b8'
    ctx.font = '500 18px system-ui, sans-serif'
    ctx.fillText(kpi.label, px + 14, 46)
    ctx.textAlign = 'right'
    ctx.fillStyle = kpi.color
    ctx.font = '700 24px ui-monospace, SFMono-Regular, Menlo, monospace'
    ctx.fillText(kpi.value, px + pw - 14, 46)
    kpiRight = px - 12
  }

  // Two-column layout: Left = Active Tasks / Department Overview, Right = Live Telemetry & Feed
  const leftX = 28
  const leftW = 946
  const rightX = 998
  const rightW = W - rightX - 28
  const bodyTop = 106

  const activeWorkers = [...snapshot.workers]
    .filter((w) => w.status !== 'idle')
    .sort((a, b) => statusRank(a.status) - statusRank(b.status))
  const openTasks = snapshot.tasks ?? []

  // Left section title
  ctx.textAlign = 'left'
  ctx.fillStyle = '#cfa25d'
  ctx.font = '600 20px ui-monospace, SFMono-Regular, Menlo, monospace'
  ctx.fillText(
    activeWorkers.length > 0
      ? 'ACTIVE MISSIONS · 实时任务队列'
      : openTasks.length > 0
        ? 'TASK CENTER · 在途与待关注任务'
        : 'WORKSPACE OVERVIEW · 部门与工位状态',
    leftX,
    bodyTop + 14,
  )

  if (activeWorkers.length > 4) {
    ctx.textAlign = 'right'
    ctx.fillStyle = '#94a3b8'
    ctx.font = '500 18px ui-monospace, Menlo, monospace'
    ctx.fillText(`+${activeWorkers.length - 4} 项更多任务`, leftX + leftW, bodyTop + 14)
  } else if (activeWorkers.length === 0 && openTasks.length > 4) {
    ctx.textAlign = 'right'
    ctx.fillStyle = '#94a3b8'
    ctx.font = '500 18px ui-monospace, Menlo, monospace'
    ctx.fillText(`共 ${tel.openIssues || openTasks.length} 项在途任务`, leftX + leftW, bodyTop + 14)
  }

  if (activeWorkers.length > 0) {
    const visible = activeWorkers.slice(0, 4)
    const cardH = 114
    const gap = 12
    visible.forEach((w, idx) => {
      const cy = bodyTop + 36 + idx * (cardH + gap)
      const isApproval = w.status === 'approval'
      const isError = w.status === 'error'
      const barColor = isApproval ? '#f59e0b' : isError ? '#f43f5e' : '#10b981'
      const cardBg = isApproval
        ? 'rgba(245, 158, 11, 0.12)'
        : isError
          ? 'rgba(244, 63, 94, 0.12)'
          : 'rgba(255, 255, 255, 0.045)'
      const borderCol = isApproval
        ? 'rgba(245, 158, 11, 0.45)'
        : isError
          ? 'rgba(244, 63, 94, 0.45)'
          : 'rgba(148, 163, 184, 0.18)'

      fillRoundRect(ctx, leftX, cy, leftW, cardH, 14)
      ctx.fillStyle = cardBg
      ctx.fill()
      ctx.strokeStyle = borderCol
      ctx.lineWidth = 1.5
      ctx.stroke()

      // Left status stripe
      fillRoundRect(ctx, leftX + 10, cy + 14, 7, cardH - 28, 4)
      ctx.fillStyle = barColor
      ctx.fill()

      // Row 1: Worker name + status pill + project slug
      ctx.textAlign = 'left'
      ctx.fillStyle = '#f8fafc'
      ctx.font = '700 26px system-ui, sans-serif'
      const nameStr = truncateText(ctx, w.name, 310)
      ctx.fillText(nameStr, leftX + 30, cy + 32)

      const nameWidth = ctx.measureText(nameStr).width
      const statusText = isApproval ? '待审批' : isError ? '异常' : '执行中'
      const pillX = leftX + 44 + nameWidth
      fillRoundRect(ctx, pillX, cy + 17, 86, 30, 8)
      ctx.fillStyle = isApproval
        ? 'rgba(245, 158, 11, 0.26)'
        : isError
          ? 'rgba(244, 63, 94, 0.26)'
          : 'rgba(16, 185, 129, 0.24)'
      ctx.fill()
      ctx.textAlign = 'center'
      ctx.fillStyle = isApproval ? '#fde68a' : isError ? '#fecdd3' : '#a7f3d0'
      ctx.font = '600 17px system-ui, sans-serif'
      ctx.fillText(statusText, pillX + 43, cy + 33)

      ctx.textAlign = 'right'
      ctx.fillStyle = '#94a3b8'
      ctx.font = '500 19px ui-monospace, SFMono-Regular, Menlo, monospace'
      ctx.fillText(truncateText(ctx, w.projectSlug, 250), leftX + leftW - 22, cy + 32)

      // Row 2: Task title & tool/approval detail
      ctx.textAlign = 'left'
      ctx.fillStyle = '#e2e8f0'
      ctx.font = '500 23px system-ui, sans-serif'
      const detailText =
        isApproval && w.approval
          ? `${w.approval.title || w.approval.tool_name} · ${w.taskTitle}`
          : w.taskTitle
      const toolText = w.liveTool ? `>_ ${w.liveTool}` : ''
      const titleMaxW = toolText ? leftW - 380 : leftW - 56
      ctx.fillText(truncateText(ctx, detailText, titleMaxW), leftX + 30, cy + 78)

      if (toolText) {
        const toolW = 326
        const tx = leftX + leftW - toolW - 18
        fillRoundRect(ctx, tx, cy + 59, toolW, 38, 9)
        ctx.fillStyle = 'rgba(15, 23, 42, 0.72)'
        ctx.fill()
        ctx.strokeStyle = 'rgba(148, 163, 184, 0.22)'
        ctx.lineWidth = 1
        ctx.stroke()
        ctx.fillStyle = isApproval ? '#fcd34d' : '#6ee7b7'
        ctx.font = '500 18px ui-monospace, SFMono-Regular, Menlo, monospace'
        ctx.fillText(truncateText(ctx, toolText, toolW - 22), tx + 12, cy + 79)
      }
    })
  } else if (openTasks.length > 0) {
    // Show live Task Center items on the Mission Control Big Screen when no live turn is streaming
    const visible = openTasks.slice(0, 4)
    const cardH = 114
    const gap = 12
    visible.forEach((task, idx) => {
      const cy = bodyTop + 36 + idx * (cardH + gap)
      const isPendingApproval = task.approvalState === 'pending'
      const isBlocked = task.status === 'blocked'
      const isReview = task.status === 'review'
      const isRunning = task.status === 'running'
      const barColor = isPendingApproval
        ? '#f59e0b'
        : isBlocked
          ? '#f43f5e'
          : isReview
            ? '#38bdf8'
            : isRunning
              ? '#10b981'
              : '#64748b'
      const statusText = isPendingApproval
        ? '待批准'
        : isReview
          ? '待验收'
          : isBlocked
            ? '已阻塞'
            : isRunning
              ? '进行中'
              : '排队中'

      fillRoundRect(ctx, leftX, cy, leftW, cardH, 14)
      ctx.fillStyle = isPendingApproval
        ? 'rgba(245, 158, 11, 0.11)'
        : isBlocked
          ? 'rgba(244, 63, 94, 0.1)'
          : 'rgba(255, 255, 255, 0.045)'
      ctx.fill()
      ctx.strokeStyle = isPendingApproval
        ? 'rgba(245, 158, 11, 0.42)'
        : isBlocked
          ? 'rgba(244, 63, 94, 0.36)'
          : 'rgba(148, 163, 184, 0.18)'
      ctx.lineWidth = 1.5
      ctx.stroke()

      fillRoundRect(ctx, leftX + 10, cy + 14, 7, cardH - 28, 4)
      ctx.fillStyle = barColor
      ctx.fill()

      ctx.textAlign = 'left'
      ctx.fillStyle = '#cfa25d'
      ctx.font = '700 22px ui-monospace, SFMono-Regular, Menlo, monospace'
      ctx.fillText(task.code, leftX + 30, cy + 32)
      const codeW = ctx.measureText(task.code).width

      const pillX = leftX + 44 + codeW
      fillRoundRect(ctx, pillX, cy + 17, 86, 30, 8)
      ctx.fillStyle = isPendingApproval
        ? 'rgba(245, 158, 11, 0.24)'
        : isBlocked
          ? 'rgba(244, 63, 94, 0.22)'
          : isRunning
            ? 'rgba(16, 185, 129, 0.22)'
            : 'rgba(56, 189, 248, 0.2)'
      ctx.fill()
      ctx.textAlign = 'center'
      ctx.fillStyle = isPendingApproval
        ? '#fde68a'
        : isBlocked
          ? '#fecdd3'
          : isRunning
            ? '#a7f3d0'
            : '#bae6fd'
      ctx.font = '600 17px system-ui, sans-serif'
      ctx.fillText(statusText, pillX + 43, cy + 33)

      ctx.textAlign = 'right'
      ctx.fillStyle = '#94a3b8'
      ctx.font = '500 19px system-ui, sans-serif'
      ctx.fillText(truncateText(ctx, `${task.ownerName} · ${task.projectSlug}`, 360), leftX + leftW - 22, cy + 32)

      ctx.textAlign = 'left'
      ctx.fillStyle = '#f1f5f9'
      ctx.font = '500 23px system-ui, sans-serif'
      ctx.fillText(truncateText(ctx, task.title, leftW - 56), leftX + 30, cy + 79)
    })
  } else {
    // Calm standby mode: show active rooms/departments grid so the screen stays rich and informative
    const rooms = [...snapshot.rooms]
      .sort((a, b) => (b.isHub ? 1 : 0) - (a.isHub ? 1 : 0) || b.workerCount - a.workerCount)
      .slice(0, 6)
    const cols = 2
    const cellW = (leftW - 16) / cols
    const cellH = 152
    rooms.forEach((r, idx) => {
      const col = idx % cols
      const row = Math.floor(idx / cols)
      const cx = leftX + col * (cellW + 16)
      const cy = bodyTop + 36 + row * (cellH + 14)
      fillRoundRect(ctx, cx, cy, cellW, cellH, 14)
      ctx.fillStyle = r.isHub ? 'rgba(207, 162, 93, 0.12)' : 'rgba(255, 255, 255, 0.045)'
      ctx.fill()
      ctx.strokeStyle = r.isHub ? 'rgba(207, 162, 93, 0.42)' : 'rgba(148, 163, 184, 0.18)'
      ctx.lineWidth = 1.5
      ctx.stroke()

      ctx.textAlign = 'left'
      ctx.fillStyle = r.isHub ? '#fde68a' : '#f8fafc'
      ctx.font = '700 25px system-ui, sans-serif'
      ctx.fillText(truncateText(ctx, r.name, cellW - 120), cx + 22, cy + 44)

      ctx.textAlign = 'right'
      ctx.fillStyle = '#94a3b8'
      ctx.font = '600 21px ui-monospace, SFMono-Regular, Menlo, monospace'
      ctx.fillText(`${r.workerCount} 工位`, cx + cellW - 22, cy + 44)

      ctx.textAlign = 'left'
      ctx.fillStyle = '#94a3b8'
      ctx.font = '500 20px system-ui, sans-serif'
      const sub = r.openIssues > 0 ? `${r.openIssues} 个开放议题 · 全员待命中` : '状态正常 · 随时可派发任务'
      ctx.fillText(truncateText(ctx, sub, cellW - 44), cx + 22, cy + 104)
    })
  }

  // Right column: Load breakdown bar + live feed
  ctx.textAlign = 'left'
  ctx.fillStyle = '#cfa25d'
  ctx.font = '600 20px ui-monospace, SFMono-Regular, Menlo, monospace'
  ctx.fillText('TELEMETRY & FEED · 实时脉搏', rightX, bodyTop + 14)

  // Telemetry summary panel
  const statY = bodyTop + 36
  const statH = 128
  fillRoundRect(ctx, rightX, statY, rightW, statH, 14)
  ctx.fillStyle = 'rgba(255, 255, 255, 0.04)'
  ctx.fill()
  ctx.strokeStyle = 'rgba(148, 163, 184, 0.16)'
  ctx.lineWidth = 1.5
  ctx.stroke()

  const total = Math.max(1, tel.totalWorkers)
  const barX = rightX + 20
  const barY = statY + 26
  const barW = rightW - 40
  const barH = 16
  fillRoundRect(ctx, barX, barY, barW, barH, 8)
  ctx.fillStyle = 'rgba(148, 163, 184, 0.2)'
  ctx.fill()

  let cursorX = barX
  const segments: Array<[number, string]> = [
    [tel.workingCount, '#10b981'],
    [tel.approvalCount, '#f59e0b'],
    [tel.errorCount, '#f43f5e'],
  ]
  for (const [count, color] of segments) {
    if (count <= 0) continue
    const segW = Math.max(12, Math.round((count / total) * barW))
    fillRoundRect(ctx, cursorX, barY, Math.min(segW, barX + barW - cursorX), barH, 6)
    ctx.fillStyle = color
    ctx.fill()
    cursorX += segW + 4
  }

  const miniStats: Array<[string, string]> = tel.taskSummary
    ? [
        ['部门', String(snapshot.rooms.length)],
        ['在途任务', String(tel.taskSummary.running + tel.taskSummary.queued + tel.taskSummary.blocked + tel.taskSummary.review)],
        ['待关注', String(tel.taskSummary.needsAttention)],
      ]
    : [
        ['部门', String(snapshot.rooms.length)],
        ['运行中', String(tel.activeRuns)],
        ['议题', String(tel.openIssues)],
      ]
  miniStats.forEach(([label, val], idx) => {
    const mx = rightX + 24 + idx * ((rightW - 48) / 3)
    ctx.textAlign = 'left'
    ctx.fillStyle = '#94a3b8'
    ctx.font = '500 17px system-ui, sans-serif'
    ctx.fillText(label, mx, statY + 72)
    ctx.fillStyle = '#f1f5f9'
    ctx.font = '700 26px ui-monospace, SFMono-Regular, Menlo, monospace'
    ctx.fillText(val, mx, statY + 104)
  })

  // Live activity feed panel
  const feedY = statY + statH + 16
  const feedH = H - feedY - 24
  fillRoundRect(ctx, rightX, feedY, rightW, feedH, 14)
  ctx.fillStyle = 'rgba(255, 255, 255, 0.035)'
  ctx.fill()
  ctx.strokeStyle = 'rgba(148, 163, 184, 0.16)'
  ctx.lineWidth = 1.5
  ctx.stroke()

  const feedItems = snapshot.feed.slice(0, 4)
  if (feedItems.length > 0) {
    const rowH = Math.floor((feedH - 28) / 4)
    feedItems.forEach((item, idx) => {
      const fy = feedY + 18 + idx * rowH
      const dotCol =
        item.tone === 'warn'
          ? '#f59e0b'
          : item.tone === 'danger'
            ? '#f43f5e'
            : item.tone === 'ok'
              ? '#10b981'
              : '#38bdf8'
      ctx.fillStyle = dotCol
      ctx.beginPath()
      ctx.arc(rightX + 24, fy + 20, 5.5, 0, Math.PI * 2)
      ctx.fill()

      ctx.textAlign = 'left'
      ctx.fillStyle = '#f8fafc'
      ctx.font = '600 19px system-ui, sans-serif'
      ctx.fillText(truncateText(ctx, item.actor, rightW - 60), rightX + 40, fy + 21)

      ctx.fillStyle = '#94a3b8'
      ctx.font = '400 18px system-ui, sans-serif'
      ctx.fillText(truncateText(ctx, item.text, rightW - 56), rightX + 40, fy + 50)

      if (idx < feedItems.length - 1) {
        ctx.fillStyle = 'rgba(148, 163, 184, 0.12)'
        ctx.fillRect(rightX + 20, fy + rowH - 6, rightW - 40, 1)
      }
    })
  } else {
    ctx.textAlign = 'center'
    ctx.fillStyle = '#94a3b8'
    ctx.font = '500 21px system-ui, sans-serif'
    ctx.fillText('实时通道已连接 · 暂无执行动态', rightX + rightW / 2, feedY + feedH / 2 - 12)
    ctx.fillStyle = '#64748b'
    ctx.font = '400 18px system-ui, sans-serif'
    ctx.fillText('在下方指令栏派发任务后会实时上屏', rightX + rightW / 2, feedY + feedH / 2 + 24)
  }
}
function canvasMap(width: number, height: number, paint: (ctx: CanvasRenderingContext2D) => void) {
  const canvas = document.createElement('canvas')
  canvas.width = width
  canvas.height = height
  const ctx = canvas.getContext('2d')
  if (ctx) paint(ctx)
  const map = new THREE.CanvasTexture(canvas)
  map.colorSpace = THREE.SRGBColorSpace
  map.anisotropy = 4
  return map
}

function randomSource(seed: number) {
  return () => {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0
    return seed / 4294967296
  }
}

function skyline(style: WorldSkyStyle) {
  const isNight = style === 'night'
  const isSunset = style === 'sunset'
  const isMorning = style === 'morning'

  return canvasMap(2048, 512, (c) => {
    const random = randomSource(47)
    const sky = c.createLinearGradient(0, 0, 0, 500)
    if (isMorning) {
      sky.addColorStop(0, '#89b4d4')
      sky.addColorStop(0.45, '#d5e6f2')
      sky.addColorStop(0.76, '#f6f3ec')
      sky.addColorStop(1, '#f4dfc6')
    } else if (isSunset) {
      sky.addColorStop(0, '#5a5a82')
      sky.addColorStop(0.36, '#a96c7e')
      sky.addColorStop(0.68, '#e89872')
      sky.addColorStop(1, '#ffd296')
    } else if (isNight) {
      sky.addColorStop(0, '#070e22')
      sky.addColorStop(0.48, '#172344')
      sky.addColorStop(0.78, '#2d3357')
      sky.addColorStop(1, '#5d475c')
    } else {
      sky.addColorStop(0, '#7faed0')
      sky.addColorStop(0.48, '#dce9f2')
      sky.addColorStop(0.78, '#fff1da')
      sky.addColorStop(1, '#f7cfa2')
    }
    c.fillStyle = sky
    c.fillRect(0, 0, 2048, 512)

    // Soft atmospheric clouds / stars
    if (!isNight) {
      for (let i = 0; i < 8; i++) {
        const cx = 140 + i * 260 + random() * 90
        const cy = 95 + random() * 85
        const cloud = c.createRadialGradient(cx, cy, 12, cx, cy, 185)
        cloud.addColorStop(0, isSunset ? 'rgba(255,214,174,0.48)' : 'rgba(255,252,245,0.44)')
        cloud.addColorStop(1, 'rgba(255,252,245,0)')
        c.fillStyle = cloud
        c.fillRect(cx - 185, cy - 82, 370, 164)
      }
    } else {
      for (let i = 0; i < 110; i++) {
        const sx = random() * 2048
        const sy = random() * 210
        c.fillStyle = `rgba(220,235,255,${0.25 + random() * 0.55})`
        c.fillRect(sx, sy, 2, 2)
      }
    }

    const colors = isNight
      ? ['#2e3659', '#1d2544', '#111830']
      : isSunset
        ? ['#a88284', '#7e5d6b', '#523d52']
        : isMorning
          ? ['#cad8e0', '#a4bac9', '#7d98ad']
          : ['#c5d3d9', '#9eb5c4', '#748fa3']

    colors.forEach((color, layer) => {
      for (let x = 0; x < 2048;) {
        const width = 28 + Math.floor(random() * 88)
        const top = Math.floor(130 + layer * 68 + random() * 155)
        c.fillStyle = color
        c.fillRect(x, top, width, 512 - top)
        if (random() < 0.65) c.fillRect(x + 6, top - 10, width * 0.6, 11)
        if (random() < 0.22) c.fillRect(x + width * 0.48, top - 52, 2, 46)
        // Sunlit/moonlit architectural side facade highlight
        c.fillStyle = isNight
          ? 'rgba(138,162,224,0.16)'
          : isSunset
            ? 'rgba(255,198,136,0.42)'
            : 'rgba(255,244,224,0.34)'
        c.fillRect(isSunset ? x + width * 0.76 : x, top, width * 0.24, 512 - top)
        for (let y = top + 9; y < 508; y += 11) {
          const litFloor = (isNight || isSunset) && random() < (isNight ? 0.44 : 0.24)
          for (let i = x + 5; i < x + width - 7; i += 9) {
            if (!isNight && !isSunset) {
              c.fillStyle = random() < 0.35 ? 'rgba(255,252,240,0.36)' : 'rgba(218,236,246,0.22)'
            } else {
              const roll = random()
              c.fillStyle =
                litFloor && roll < 0.62
                  ? isSunset
                    ? '#ffe0a8b8'
                    : '#ffd999cc'
                  : roll < 0.14
                    ? '#93c5fd88'
                    : isSunset
                      ? 'rgba(255,205,165,0.16)'
                      : 'rgba(65,86,128,0.22)'
            }
            c.fillRect(i, y, 5, 5)
          }
        }
        x += width + Math.floor(random() * 10)
      }
    })

    const glowX = isSunset ? 1580 : isMorning ? 360 : 420
    const glowY = isSunset ? 235 : 150
    const glow = c.createRadialGradient(glowX, glowY, 16, glowX, glowY, isSunset ? 660 : 560)
    glow.addColorStop(
      0,
      isNight
        ? 'rgba(156,184,255,0.24)'
        : isSunset
          ? 'rgba(255,214,148,0.92)'
          : 'rgba(255,249,230,0.88)',
    )
    glow.addColorStop(1, 'transparent')
    c.fillStyle = glow
    c.fillRect(0, 0, 2048, 512)

    // Subtle lower horizon haze
    const mist = c.createLinearGradient(0, 340, 0, 512)
    mist.addColorStop(0, 'transparent')
    mist.addColorStop(
      1,
      isNight
        ? 'rgba(14,22,40,0.58)'
        : isSunset
          ? 'rgba(255,204,158,0.48)'
          : isMorning
            ? 'rgba(240,246,252,0.55)'
            : 'rgba(248,235,216,0.52)',
    )
    c.fillStyle = mist
    c.fillRect(0, 340, 2048, 172)
  })
}

function parquet(style: WorldSkyStyle, width: number, depth: number, bays: number) {
  const isNight = style === 'night'
  const isSunset = style === 'sunset'
  const isMorning = style === 'morning'

  return canvasMap(2048, 1024, (c) => {
    const random = randomSource(192)
    c.scale(2048 / width, 1024 / depth)
    c.fillStyle = isNight ? '#241a16' : isSunset ? '#78503a' : isMorning ? '#8e7863' : '#845f46'
    c.fillRect(0, 0, width, depth)
    for (let z = 0; z < depth; z += 0.22) {
      for (let x = -random() * 2.4; x < width; x += 2.4) {
        const tone = random()
        c.fillStyle = isNight
          ? tone < 0.33
            ? '#644230'
            : tone < 0.66
              ? '#593a2a'
              : '#4f3325'
          : isMorning
            ? tone < 0.33
              ? '#ddc4a8'
              : tone < 0.66
                ? '#d5ba9d'
                : '#ccb092'
            : isSunset
              ? tone < 0.33
                ? '#cc9d73'
                : tone < 0.66
                  ? '#c29066'
                  : '#b8855c'
              : tone < 0.33
                ? '#d6b28d'
                : tone < 0.66
                  ? '#cea680'
                  : '#c69d76'
        c.fillRect(x, z, 2.392, 0.213)
        c.fillStyle = `rgba(52,26,12,${0.03 + random() * 0.11})`
        c.fillRect(x, z, 2.4, 0.22)
        for (let i = 0; i < 10; i++) {
          c.fillStyle = random() < 0.5 ? 'rgba(255,238,205,0.1)' : 'rgba(42,20,10,0.08)'
          c.fillRect(x + random() * 1.1, z + random() * 0.2, random() * 1.35, 0.011)
        }
      }
    }

    // Diffuse window light shafts across the timber floor (angled to match sun azimuth)
    c.save()
    const light = c.createLinearGradient(0, 0, 0, depth)
    light.addColorStop(
      0,
      isNight
        ? 'rgba(155,192,255,0.22)'
        : isSunset
          ? 'rgba(255,198,130,0.62)'
          : isMorning
            ? 'rgba(244,250,255,0.62)'
            : 'rgba(255,248,225,0.58)',
    )
    light.addColorStop(
      0.75,
      isNight
        ? 'rgba(130,170,240,0.04)'
        : isSunset
          ? 'rgba(255,188,120,0.18)'
          : 'rgba(255,244,218,0.14)',
    )
    light.addColorStop(1, 'transparent')
    c.fillStyle = light
    const skew = isMorning ? -0.48 : isSunset ? 0.65 : 0.42
    c.transform(1, 0, skew, 1, 0, 0)
    for (let i = -1; i <= bays + 1; i++) {
      c.fillRect((i * width) / bays + 0.08, 0, width / bays - 0.18, depth)
    }
    c.restore()

    // Subtle architectural contact occlusion along rear wall & outer perimeter
    const rearAO = c.createLinearGradient(0, 0, 0, 1.1)
    rearAO.addColorStop(0, isNight ? 'rgba(5,8,15,0.45)' : 'rgba(45,30,18,0.26)')
    rearAO.addColorStop(1, 'transparent')
    c.fillStyle = rearAO
    c.fillRect(0, 0, width, 1.1)

    const frontEdge = c.createLinearGradient(0, depth - 0.65, 0, depth)
    frontEdge.addColorStop(0, 'transparent')
    frontEdge.addColorStop(1, isNight ? 'rgba(5,8,15,0.3)' : 'rgba(45,30,18,0.14)')
    c.fillStyle = frontEdge
    c.fillRect(0, depth - 0.65, width, 0.65)
  })
}

// Batch architectural details by material. The meshes are owned by the scene group.
export function buildInterior(
  group: THREE.Group,
  snapshot: WorldSnapshot,
  bounds: WorldBounds,
  skyStyle: WorldSkyStyle,
) {
  const day = skyStyle !== 'night'
  const isSunset = skyStyle === 'sunset'
  const { width, depth, x, z, back, front } = interiorBounds(bounds)
  const bays = Math.max(4, Math.ceil(width / 2.4))
  const random = randomSource(934)
  const frame = day ? '#2f383d' : '#151e2c'
  const wood = day ? '#9e6843' : '#653c2a'
  const darkWood = day ? '#4a3327' : '#2a1b16'
  const trim = day ? '#cfa25d' : '#bf9352'
  const stone = day ? '#dfd8ca' : '#2d3647'
  const ceramic = day ? '#efeae0' : '#4a5568'
  const boxes: Array<[THREE.Matrix4, string]> = []
  const metals: typeof boxes = []
  const leaves: typeof boxes = []
  const glass: typeof boxes = []
  const lights: typeof boxes = []
  const obj = new THREE.Object3D()

  function part(
    px: number,
    py: number,
    pz: number,
    w: number,
    h: number,
    d: number,
    color: string,
    batch = boxes,
    angle = 0,
    tilt = 0,
  ) {
    obj.position.set(px, py, pz)
    obj.rotation.set(0, angle, tilt, 'YXZ')
    obj.scale.set(w, h, d)
    obj.updateMatrix()
    batch.push([obj.matrix.clone(), color])
  }

  function batch(items: typeof boxes, geometry: THREE.BufferGeometry, material: THREE.Material, cast = false) {
    if (!items.length) return
    const mesh = new THREE.InstancedMesh(geometry, material, items.length)
    items.forEach(([matrix, color], i) => {
      mesh.setMatrixAt(i, matrix)
      mesh.setColorAt(i, new THREE.Color(color))
    })
    mesh.castShadow = cast
    mesh.receiveShadow = items === boxes || items === leaves || items === metals
    group.add(mesh)
  }

  function planter(px: number, pz: number, w: number, y = 0) {
    part(px, y + 0.2, pz, w, 0.4, 0.4, stone)
    part(px, y + 0.405, pz, w + 0.015, 0.018, 0.415, trim, metals)
    part(px, y + 0.405, pz, w - 0.06, 0.02, 0.34, '#3a2f24')
    const count = Math.ceil(w * 15)
    for (let i = 0; i < count; i++) {
      const h = 0.2 + random() * 0.46
      part(
        px + (random() - 0.5) * (w - 0.14),
        y + 0.42 + h * 0.28,
        pz + (random() - 0.5) * 0.24,
        0.14 + random() * 0.06,
        h,
        0.055,
        ['#264f3d', '#497654', '#719459', '#32634b'][i % 4],
        leaves,
        random() * 6.28,
        random() * 1.5 - 0.75,
      )
    }
  }

  // Layered cutaway architectural base plinth + recessed brushed-brass reveal
  part(x, -0.18, z, width + 0.16, 0.32, depth + 0.16, frame)
  part(x, -0.34, z, width - 0.2, 0.06, depth - 0.2, '#171c22')
  part(x, -0.06, front + 0.082, width + 0.12, 0.024, 0.018, trim, metals)
  part(x, -0.06, back - 0.082, width + 0.12, 0.024, 0.018, trim, metals)

  const floor = new THREE.Mesh(
    new THREE.PlaneGeometry(width, depth),
    new THREE.MeshStandardMaterial({
      map: parquet(skyStyle, width, depth, bays),
      roughness: day ? 0.54 : 0.46,
      metalness: 0.04,
    }),
  )
  floor.rotation.x = -Math.PI / 2
  floor.position.set(x, 0, z)
  floor.receiveShadow = true
  group.add(floor)

  // Panoramic floor-to-ceiling skyline curtain wall
  const windows = new THREE.Mesh(
    new THREE.PlaneGeometry(width, 3.65),
    new THREE.MeshBasicMaterial({ map: skyline(skyStyle), toneMapped: false }),
  )
  windows.position.set(x, 1.86, back)
  group.add(windows)

  // Curtain wall anodized mullions, architectural header soffit & warm indirect cove strip
  for (let i = 0; i <= bays; i++) {
    const mx = x - width / 2 + (i * width) / bays
    const major = i === 0 || i === bays || i % 3 === 0
    part(mx, 1.86, back + 0.04, major ? 0.11 : 0.06, 3.72, major ? 0.18 : 0.12, frame)
  }
  part(x, 3.72, back + 0.04, width + 0.18, 0.16, 0.42, frame)
  part(x, 3.61, back + 0.18, width, 0.036, 0.045, day ? '#fff0cf' : '#ffda9e', lights)
  part(x, 2.92, back + 0.02, width, 0.036, 0.08, frame)
  part(x, 0.2, back + 0.02, width, 0.4, 0.26, frame)
  part(x, 0.41, back + 0.03, width, 0.022, 0.28, stone)

  // Signature walnut slat acoustic feature wall behind the Hub Commander
  const center = snapshot.rooms.find((r) => r.isHub)?.x ?? x
  part(center, 1.84, back + 0.18, 5.4, 3.62, 0.22, darkWood)
  part(center - 2.71, 1.84, back + 0.24, 0.028, 3.62, 0.16, trim, metals)
  part(center + 2.71, 1.84, back + 0.24, 0.028, 3.62, 0.16, trim, metals)
  part(center, 3.55, back + 0.34, 5.2, 0.028, 0.03, day ? '#ffe8b8' : '#ffd289', lights)
  for (let i = -21; i <= 21; i++) {
    part(center + i * 0.122, 1.84, back + 0.31, 0.072, 3.62, 0.11, wood)
  }

  const wordmark = canvasMap(1024, 160, (c) => {
    c.textAlign = 'center'
    c.shadowColor = day ? 'rgba(42,24,10,0.45)' : 'rgba(255,205,120,0.55)'
    c.shadowBlur = day ? 8 : 16
    c.fillStyle = day ? '#fdf3de' : '#ffebbf'
    c.font = '600 84px "Inter", "SF Pro Display", system-ui, sans-serif'
    c.fillText('A S T M O R A', 512, 106)
  })
  const sign = new THREE.Mesh(
    new THREE.PlaneGeometry(2.75, 0.43),
    new THREE.MeshBasicMaterial({ map: wordmark, transparent: true, toneMapped: false }),
  )
  sign.position.set(center, 3.27, back + 0.4)
  group.add(sign)

  // Recessed anodized aluminum & brushed-brass housing for the live Mission Control Big Screen
  const screen = wallScreenPose(snapshot, bounds)
  part(screen.x, screen.y, screen.z - 0.045, screen.width + 0.18, screen.height + 0.16, 0.08, '#141922')
  part(screen.x, screen.y + screen.height / 2 + 0.085, screen.z - 0.02, screen.width + 0.2, 0.022, 0.09, trim, metals)
  part(screen.x, screen.y - screen.height / 2 - 0.085, screen.z - 0.02, screen.width + 0.2, 0.022, 0.09, trim, metals)
  planter(center, back + 0.66, 5.2)

  // Side glass architectural balustrades with brushed brass cap rails
  for (const side of [-1, 1]) {
    const edge = x + side * (width / 2 - 0.08)
    part(edge, 0.18, z, 0.18, 0.36, depth, frame)
    part(edge, 0.78, z, 0.036, 0.82, depth, day ? '#a8d5e8' : '#7cb8db', glass)
    part(edge, 1.2, z, 0.085, 0.04, depth, trim, metals)
    for (let i = back; i <= front; i += 2.1) {
      part(edge, 0.78, i, 0.055, 0.84, 0.055, frame)
    }
    planter(edge - side * 0.52, back + 0.55, 0.84)
    planter(edge - side * 0.52, front - 0.46, 0.84)
  }

  // Architectural low walnut credenzas & frosted acoustic dividers behind satellite rooms
  for (const room of snapshot.rooms) {
    if (room.isHub || room.id === 'hub-core') continue
    const rear = room.z - room.depth / 2 + 0.18
    const w = room.width - 0.34
    part(room.x, 0.34, rear, w, 0.54, 0.28, wood)
    part(room.x, 0.055, rear, w - 0.14, 0.07, 0.22, darkWood)
    part(room.x, 0.625, rear, w + 0.02, 0.032, 0.31, stone)
    part(room.x, 0.645, rear + 0.14, w - 0.2, 0.014, 0.014, trim, metals)
    // Frosted acoustic glass divider above credenza
    part(room.x, 0.99, rear - 0.06, w, 0.68, 0.03, day ? '#b6dbe8' : '#7fb5d4', glass)
    part(room.x, 1.34, rear - 0.06, w, 0.04, 0.052, frame)
    for (const dir of [-1, 1]) {
      part(room.x + dir * (w / 2), 0.99, rear - 0.06, 0.04, 0.7, 0.052, frame)
    }
    // Planter + architectural ceramic vase + books on credenza top
    planter(room.x - w / 2 + 0.46, rear + 0.02, 0.82, 0.64)
    part(room.x + 0.08, 0.78, rear + 0.04, 0.11, 0.26, 0.11, ceramic)
    part(room.x + 0.22, 0.74, rear + 0.05, 0.08, 0.18, 0.08, trim, metals)
    for (let i = 0; i < 8; i++) {
      const h = 0.21 + random() * 0.16
      part(
        room.x + w / 2 - 0.22 - i * 0.082,
        0.645 + h / 2,
        rear + 0.06,
        0.066,
        h,
        0.16,
        [frame, stone, '#93523b', '#4d6f67'][i % 4],
      )
    }
  }

  // Server rack louver blades & crisp status LEDs aligned to buildRacks monoliths
  for (const rack of snapshot.racks) {
    for (let i = 0; i < 9; i++) {
      const y = 0.24 + i * 0.155
      part(rack.x, y, rack.z + 0.382, 0.76, 0.11, 0.022, '#101722')
      part(
        rack.x - 0.3,
        y,
        rack.z + 0.398,
        0.048,
        0.02,
        0.01,
        rack.online ? (i % 3 === 0 ? '#34d399' : '#38bdf8') : '#475569',
        lights,
      )
      part(rack.x + 0.08, y, rack.z + 0.394, 0.44, 0.016, 0.008, '#1e2b3d')
    }
  }

  // Warm architectural interior accent lights (zero shadow-pass cost; gives sunset & night rich warm pools)
  const hubRoom = snapshot.rooms.find((r) => r.isHub || r.id === 'hub-core')
  if (!day || isSunset) {
    const hubLight = new THREE.PointLight('#ffcf8a', isSunset ? 3.8 : 6.5, 16, 1.5)
    hubLight.position.set(hubRoom?.x ?? x, 3.1, (hubRoom?.z ?? z) + 0.2)
    group.add(hubLight)

    const wingOffset = Math.max(4.5, width * 0.28)
    for (const dir of [-1, 1]) {
      const wingLight = new THREE.PointLight('#ffd79c', isSunset ? 2.6 : 4.6, 15, 1.6)
      wingLight.position.set(x + dir * wingOffset, 2.9, z + 0.3)
      group.add(wingLight)
    }
  } else {
    const wallWash = new THREE.PointLight('#ffe8c4', 2.4, 14, 1.6)
    wallWash.position.set(center, 3.1, back + 1.2)
    group.add(wallWash)
  }

  batch(boxes, new THREE.BoxGeometry(), new THREE.MeshStandardMaterial({ roughness: 0.64, metalness: 0.06 }), true)
  batch(metals, new THREE.BoxGeometry(), new THREE.MeshStandardMaterial({ roughness: 0.28, metalness: 0.72 }), false)
  batch(leaves, new THREE.SphereGeometry(0.5, 7, 5), new THREE.MeshStandardMaterial({ roughness: 0.78 }), true)
  batch(
    glass,
    new THREE.BoxGeometry(),
    new THREE.MeshPhysicalMaterial({
      transparent: true,
      opacity: day ? 0.24 : 0.2,
      depthWrite: false,
      roughness: 0.14,
      metalness: 0.08,
    }),
    false,
  )
  batch(lights, new THREE.BoxGeometry(), new THREE.MeshBasicMaterial({ toneMapped: false }), false)
}
