export type TransportPathKind = 'local' | 'direct' | 'relay' | undefined

export type QualityTierIndex = 0 | 1 | 2 | 3 | 4

export type QualityTierMode = 'auto' | QualityTierIndex

export type ViewerDeviceClass = 'desktop-4k' | 'desktop-hd' | 'desktop-eco' | 'pip' | 'phone'

export type ViewerDeviceProfile = {
  deviceClass: ViewerDeviceClass
  deviceLabel: string
  maxEdge: number
  maxFps: number
  maxBitrateKbps: number
  allowLosslessRefine: boolean
}

export type QualityTierSpec = {
  index: QualityTierIndex
  code: 'T0' | 'T1' | 'T2' | 'T3' | 'T4'
  label: string
  shortLabel: string
  maxEdge: number
  fps: number
  bitrateKbps: number
  losslessRefine: boolean
  /** Upper RTT bound (ms) considered healthy enough to hold or recover into this tier. */
  maxHealthyRttMs: number
}

/**
 * 5-tier monotonic adaptive quality ladder ("按设备与网络选最优，拥塞逐级递减，平稳逐级恢复"):
 * - T0..T2 keep tiled lossless RGB 4:4:4 text refinement active while stepping bitrate/fps/resolution.
 * - T3..T4 disable lossless PNG refinement and shrink capture edge so weak/congested links dedicate
 *   100% of bandwidth to low-latency interactive H.264 frames.
 */
export const QUALITY_TIERS: readonly QualityTierSpec[] = [
  {
    index: 0,
    code: 'T0',
    label: '极清原画',
    shortLabel: '极清',
    maxEdge: 3840,
    fps: 60,
    bitrateKbps: 24_000,
    losslessRefine: true,
    maxHealthyRttMs: 22,
  },
  {
    index: 1,
    code: 'T1',
    label: '超清流畅',
    shortLabel: '超清',
    maxEdge: 2560,
    fps: 60,
    bitrateKbps: 14_000,
    losslessRefine: true,
    maxHealthyRttMs: 55,
  },
  {
    index: 2,
    code: 'T2',
    label: '高清均衡',
    shortLabel: '均衡',
    maxEdge: 1920,
    fps: 45,
    bitrateKbps: 8_000,
    losslessRefine: true,
    maxHealthyRttMs: 110,
  },
  {
    index: 3,
    code: 'T3',
    label: '弱网流畅',
    shortLabel: '流畅',
    maxEdge: 1600,
    fps: 30,
    bitrateKbps: 4_500,
    losslessRefine: false,
    maxHealthyRttMs: 185,
  },
  {
    index: 4,
    code: 'T4',
    label: '极速保连',
    shortLabel: '保连',
    maxEdge: 1280,
    fps: 20,
    bitrateKbps: 2_000,
    losslessRefine: false,
    maxHealthyRttMs: Number.POSITIVE_INFINITY,
  },
] as const

export function normalizeQualityTierMode(raw: unknown): QualityTierMode {
  if (raw === 'auto' || raw === null || raw === undefined) return 'auto'
  const n = Number(raw)
  if (n === 0 || n === 1 || n === 2 || n === 3 || n === 4) return n
  return 'auto'
}

export type DeviceProfileInput = {
  viewportW: number
  viewportH: number
  dpr: number
  isPhone: boolean
  compact: boolean
  hardwareConcurrency?: number
  userMaxFps?: number
  userMaxBitrateMbps?: number
  userMaxEdge?: number
}

/**
 * Computes the optimal quality ceiling for the current viewer device & window form factor.
 */
export function detectViewerDeviceProfile(input: DeviceProfileInput): ViewerDeviceProfile {
  const safeDpr = Number.isFinite(input.dpr) && input.dpr > 0 ? Math.min(3, input.dpr) : 1
  const physLongEdge = Math.round(
    Math.max(input.viewportW || 1920, input.viewportH || 1080) * safeDpr,
  )
  const cores =
    typeof input.hardwareConcurrency === 'number' && input.hardwareConcurrency > 0
      ? input.hardwareConcurrency
      : 8
  const userFps =
    typeof input.userMaxFps === 'number' && input.userMaxFps >= 15
      ? Math.min(120, Math.round(input.userMaxFps))
      : 60
  const userKbps =
    typeof input.userMaxBitrateMbps === 'number' && input.userMaxBitrateMbps > 0
      ? Math.round(input.userMaxBitrateMbps * 1000)
      : undefined
  const userEdge =
    typeof input.userMaxEdge === 'number' && input.userMaxEdge >= 480
      ? Math.min(3840, Math.round(input.userMaxEdge))
      : 3840

  if (input.compact) {
    return {
      deviceClass: 'pip',
      deviceLabel: '画中画省流',
      maxEdge: Math.min(960, userEdge),
      maxFps: Math.min(30, userFps),
      maxBitrateKbps: Math.min(4_500, userKbps ?? 4_500),
      allowLosslessRefine: false,
    }
  }

  if (input.isPhone) {
    return {
      deviceClass: 'phone',
      deviceLabel: '移动设备',
      maxEdge: Math.min(1920, Math.max(1080, physLongEdge), userEdge),
      maxFps: Math.min(60, userFps),
      maxBitrateKbps: Math.min(12_000, userKbps ?? 12_000),
      allowLosslessRefine: false,
    }
  }

  if (cores <= 4) {
    return {
      deviceClass: 'desktop-eco',
      deviceLabel: '轻量桌面',
      maxEdge: Math.min(1920, userEdge),
      maxFps: Math.min(60, userFps),
      maxBitrateKbps: Math.min(14_000, userKbps ?? 14_000),
      allowLosslessRefine: true,
    }
  }

  if (physLongEdge >= 2560) {
    return {
      deviceClass: 'desktop-4k',
      deviceLabel: physLongEdge >= 3600 ? '4K 高分桌面' : '2K 高分桌面',
      maxEdge: Math.min(3840, userEdge),
      maxFps: userFps,
      maxBitrateKbps: userKbps ? Math.min(32_000, userKbps) : 24_000,
      allowLosslessRefine: true,
    }
  }

  return {
    deviceClass: 'desktop-hd',
    deviceLabel: '1080P 桌面',
    maxEdge: Math.min(1920, userEdge),
    maxFps: userFps,
    maxBitrateKbps: userKbps ? Math.min(24_000, userKbps) : 20_000,
    allowLosslessRefine: true,
  }
}

export type EffectiveStreamParams = {
  maxEdge: number
  fps: number
  bitrateKbps: number
  losslessRefine: boolean
}

export function resolveEffectiveTierParams(
  tierIndex: number,
  profile: ViewerDeviceProfile,
  userCeiling?: { maxFps?: number; maxBitrateMbps?: number },
): EffectiveStreamParams {
  const clampedIdx = Math.max(0, Math.min(QUALITY_TIERS.length - 1, Math.round(tierIndex)))
  const tier = QUALITY_TIERS[clampedIdx]
  const fpsCap =
    typeof userCeiling?.maxFps === 'number' && userCeiling.maxFps >= 15
      ? Math.min(profile.maxFps, Math.round(userCeiling.maxFps))
      : profile.maxFps
  const kbpsCap =
    typeof userCeiling?.maxBitrateMbps === 'number' && userCeiling.maxBitrateMbps > 0
      ? Math.min(32_000, Math.round(userCeiling.maxBitrateMbps * 1000))
      : profile.maxBitrateKbps

  // At T0 on LAN desktop, honor higher user-selected FPS (90/120) or bitrate (32M) within device cap.
  const tierFps = clampedIdx === 0 ? Math.max(tier.fps, fpsCap) : Math.min(tier.fps, fpsCap)
  const tierKbps = clampedIdx === 0 ? Math.min(Math.max(tier.bitrateKbps, kbpsCap), 32_000) : Math.min(tier.bitrateKbps, kbpsCap)

  return {
    maxEdge: Math.min(tier.maxEdge, profile.maxEdge),
    fps: Math.max(15, Math.min(fpsCap, tierFps)),
    bitrateKbps: Math.max(1_500, Math.min(kbpsCap, tierKbps)),
    losslessRefine: tier.losslessRefine && profile.allowLosslessRefine,
  }
}

/**
 * Resolves exact stream parameters when the user manually locks a specific tier (`T0..T4`).
 * Honors the chosen tier's exact spec without allowing network path or ABR caps to override it.
 */
export function resolveLockedTierParams(
  tierIndex: QualityTierIndex,
  profile: ViewerDeviceProfile,
): EffectiveStreamParams {
  const tier = QUALITY_TIERS[tierIndex]
  return {
    maxEdge: tier.maxEdge,
    fps: tier.fps,
    bitrateKbps: tier.bitrateKbps,
    losslessRefine: tier.losslessRefine && profile.deviceClass !== 'phone',
  }
}

/**
 * Returns the highest tier index allowed by the current network path (0 = best, 4 = weakest).
 */
export function maxAllowedTierForPath(path: TransportPathKind, profile: ViewerDeviceProfile): number {
  if (profile.deviceClass === 'pip') return 3
  if (path === 'relay') return 2
  return 0
}

export type AdaptiveTickInput = {
  nowMs: number
  rttMs?: number
  path: TransportPathKind
  idrBursts: number
  measuredFps: number
  measuredKbps: number
  backend: 'webcodecs' | 'mse' | 'jpeg' | 'none'
  userMaxFps?: number
  userMaxBitrateMbps?: number
}

export type AdaptiveTierSnapshot = {
  index: QualityTierIndex
  code: QualityTierSpec['code']
  label: string
  total: number
  deviceLabel: string
  auto: boolean
  locked: boolean
}

export type AdaptiveTickDecision = {
  changed: boolean
  direction: 'down' | 'up' | 'none'
  reason: string
  tier: QualityTierSpec
  effective: EffectiveStreamParams
  snapshot: AdaptiveTierSnapshot
}

/**
 * Hysteresis-protected 5-tier adaptive quality controller:
 * - In `'auto'` mode: steps DOWN cleanly one tier at a time on congestion/RTT inflation/IDR bursts,
 *   and steps UP conservatively after sustained calm RTT + per-tier cooldown.
 * - In manual locked mode (`0..4`): strictly holds the user-selected tier and NEVER auto-jumps to
 *   any other tier regardless of RTT, Relay path, or packet loss.
 */
export class AdaptiveQualityController {
  private profile: ViewerDeviceProfile
  private tierIndex: QualityTierIndex
  private lockedTier: QualityTierIndex | null = null
  private baselineRttMs = 0
  private congestedStreak = 0
  private calmStreak = 0
  private readonly tierCooldownUntilMs = new Map<number, number>()

  constructor(
    profile: ViewerDeviceProfile,
    initialPath?: TransportPathKind,
    initialMode: QualityTierMode = 'auto',
  ) {
    this.profile = profile
    if (initialMode === 'auto') {
      this.lockedTier = null
      this.tierIndex = maxAllowedTierForPath(initialPath, profile) as QualityTierIndex
    } else {
      this.lockedTier = initialMode
      this.tierIndex = initialMode
    }
  }

  setMode(
    mode: QualityTierMode,
    userCeiling?: { maxFps?: number; maxBitrateMbps?: number },
    currentPath?: TransportPathKind,
  ): { changed: boolean; effective: EffectiveStreamParams; snapshot: AdaptiveTierSnapshot } {
    const prevLocked = this.lockedTier
    const prevIdx = this.tierIndex
    this.congestedStreak = 0
    this.calmStreak = 0
    if (mode === 'auto') {
      const wasLocked = this.lockedTier !== null
      this.lockedTier = null
      this.tierCooldownUntilMs.clear()
      const minIdx = maxAllowedTierForPath(currentPath, this.profile) as QualityTierIndex
      if (wasLocked || this.tierIndex < minIdx) {
        this.tierIndex = minIdx
      }
      return {
        changed: prevLocked !== null || prevIdx !== this.tierIndex,
        effective: this.getCurrentEffective(userCeiling),
        snapshot: this.getSnapshot(true),
      }
    }
    this.lockedTier = mode
    this.tierIndex = mode
    return {
      changed: prevLocked !== mode || prevIdx !== mode,
      effective: this.getCurrentEffective(userCeiling),
      snapshot: this.getSnapshot(false),
    }
  }

  isLocked(): boolean {
    return this.lockedTier !== null
  }

  updateDeviceProfile(profile: ViewerDeviceProfile): void {
    this.profile = profile
    if (this.lockedTier !== null) {
      this.tierIndex = this.lockedTier
      return
    }
    const minIdx = maxAllowedTierForPath(undefined, profile) as QualityTierIndex
    if (this.tierIndex < minIdx) {
      this.tierIndex = minIdx
    }
  }

  getSnapshot(auto: boolean): AdaptiveTierSnapshot {
    const idx = this.lockedTier ?? this.tierIndex
    const tier = QUALITY_TIERS[idx]
    const locked = this.lockedTier !== null
    return {
      index: idx,
      code: tier.code,
      label: tier.label,
      total: QUALITY_TIERS.length,
      deviceLabel: this.profile.deviceLabel,
      auto: auto && !locked,
      locked,
    }
  }

  getCurrentEffective(userCeiling?: {
    maxFps?: number
    maxBitrateMbps?: number
  }): EffectiveStreamParams {
    if (this.lockedTier !== null) {
      return resolveLockedTierParams(this.lockedTier, this.profile)
    }
    return resolveEffectiveTierParams(this.tierIndex, this.profile, userCeiling)
  }

  evaluateTick(input: AdaptiveTickInput): AdaptiveTickDecision {
    const ceiling = {
      maxFps: input.userMaxFps,
      maxBitrateMbps: input.userMaxBitrateMbps,
    }
    // Hard lock invariant: once the user manually selects a tier (T0..T4), NEVER auto-jump.
    if (this.lockedTier !== null) {
      this.tierIndex = this.lockedTier
      this.congestedStreak = 0
      this.calmStreak = 0
      const tier = QUALITY_TIERS[this.lockedTier]
      return {
        changed: false,
        direction: 'none',
        reason: '已手动锁定档位',
        tier,
        effective: resolveLockedTierParams(this.lockedTier, this.profile),
        snapshot: this.getSnapshot(false),
      }
    }
    const minAllowedIdx = maxAllowedTierForPath(input.path, this.profile) as QualityTierIndex
    const rtt =
      typeof input.rttMs === 'number' && Number.isFinite(input.rttMs) && input.rttMs >= 0
        ? input.rttMs
        : undefined
    if (rtt !== undefined) {
      const sample = Math.max(1, rtt)
      this.baselineRttMs =
        this.baselineRttMs === 0
          ? sample
          : Math.min(this.baselineRttMs * 0.992 + sample * 0.008, sample)
    }

    const prevIdx = this.tierIndex
    let reason = ''

    // 1. Hard path ceiling (e.g., switching onto Relay immediately caps to T2 to prevent bufferbloat).
    if (this.tierIndex < minAllowedIdx) {
      this.tierIndex = minAllowedIdx
      this.congestedStreak = 0
      this.calmStreak = 0
      reason = input.path === 'relay' ? '中继链路自动控流' : '设备省流上限'
      return this.buildDecision(prevIdx, ceiling, reason)
    }

    const curTier = QUALITY_TIERS[this.tierIndex]
    const rttExceedsTier = rtt !== undefined && rtt > curTier.maxHealthyRttMs
    const rttSpikedAboveBase =
      rtt !== undefined &&
      this.baselineRttMs > 0 &&
      rtt > Math.max(this.baselineRttMs * 1.9 + 35, 115)
    const severeRtt = rtt !== undefined && rtt > 260
    const rttCalmNearBase =
      input.path === 'local' ||
      (rtt !== undefined && this.baselineRttMs > 0 && rtt <= this.baselineRttMs + 20)
    const decodeOrLinkStall =
      !rttCalmNearBase &&
      input.backend !== 'jpeg' &&
      input.measuredKbps > 2_800 &&
      input.measuredFps > 0 &&
      input.measuredFps < 14

    const congestedNow =
      input.idrBursts >= 2 || rttExceedsTier || rttSpikedAboveBase || decodeOrLinkStall

    if (congestedNow) {
      this.calmStreak = 0
      this.congestedStreak += 1
      const needStreak = input.idrBursts >= 2 || severeRtt ? 1 : 2
      if (this.congestedStreak >= needStreak && this.tierIndex < QUALITY_TIERS.length - 1) {
        const dropSteps = severeRtt && this.tierIndex <= 1 ? 2 : 1
        const oldIdx = this.tierIndex
        this.tierIndex = Math.min(
          QUALITY_TIERS.length - 1,
          this.tierIndex + dropSteps,
        ) as QualityTierIndex
        this.congestedStreak = 0
        // Prevent rapid ping-pong back into the tier that just congested.
        this.tierCooldownUntilMs.set(oldIdx, input.nowMs + 15_000)
        reason =
          input.idrBursts >= 2
            ? '丢包恢复触发逐级降档'
            : severeRtt
              ? `高延迟 (${Math.round(rtt ?? 0)}ms) 快速降档`
              : `延迟升高 (${Math.round(rtt ?? 0)}ms) 逐级降档`
      }
      return this.buildDecision(prevIdx, ceiling, reason)
    }

    // Network is calm on the current tick: check conservative step-up recovery (1 tier at a time).
    this.congestedStreak = 0
    if (this.tierIndex > minAllowedIdx) {
      const targetUpIdx = (this.tierIndex - 1) as QualityTierIndex
      const targetTier = QUALITY_TIERS[targetUpIdx]
      const cooldownUntil = this.tierCooldownUntilMs.get(targetUpIdx) ?? 0
      const rttFitsTarget =
        rtt === undefined || rtt <= Math.max(targetTier.maxHealthyRttMs * 0.85, 16)
      if (rttFitsTarget && input.nowMs >= cooldownUntil && input.idrBursts === 0) {
        this.calmStreak += 1
        if (this.calmStreak >= 8) {
          this.tierIndex = targetUpIdx
          this.calmStreak = 0
          reason = '网络恢复稳定，逐级升档'
        }
      } else {
        this.calmStreak = 0
      }
    } else {
      this.calmStreak = 0
    }

    return this.buildDecision(prevIdx, ceiling, reason)
  }

  private buildDecision(
    prevIdx: number,
    ceiling: { maxFps?: number; maxBitrateMbps?: number },
    reason: string,
  ): AdaptiveTickDecision {
    const tier = QUALITY_TIERS[this.tierIndex]
    const direction =
      this.tierIndex > prevIdx ? 'down' : this.tierIndex < prevIdx ? 'up' : 'none'
    return {
      changed: this.tierIndex !== prevIdx,
      direction,
      reason,
      tier,
      effective: resolveEffectiveTierParams(this.tierIndex, this.profile, ceiling),
      snapshot: this.getSnapshot(true),
    }
  }
}
