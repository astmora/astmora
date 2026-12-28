import type { WorldBounds, WorldSnapshot, WorldWorker } from '@/lib/world-scene-model'

export type WorkerMotionMode = 'seated' | 'walking_to' | 'lingering' | 'returning'
export type RoamDestinationKind = 'coffee' | 'wallscreen' | 'bonsai' | 'huddle'

export type BossPose = {
  active: boolean
  x: number
  z: number
  yaw: number
  moving: boolean
  stridePhase: number
}

export type BossNearbyTarget =
  | { kind: 'worker'; key: string; name: string; distance: number }
  | { kind: 'coffee'; name: string; distance: number }
  | { kind: 'bonsai'; name: string; distance: number }
  | { kind: 'wallscreen'; name: string; distance: number }

export type WorkerBehaviorPose = {
  key: string
  mode: WorkerMotionMode
  destination: RoamDestinationKind | null
  x: number
  z: number
  yaw: number
  stridePhase: number
  moodEmoji: string
  moodLabel: string
  waveRemaining: number
}

export type RoboCatPose = {
  x: number
  z: number
  yaw: number
  moving: boolean
  stridePhase: number
  hopHeight: number
  curiousTilt: number
}

export type DirectorShot =
  | { kind: 'overview' }
  | { kind: 'worker'; key: string; priority: 'approval' | 'working' | 'hub' }
  | { kind: 'wallscreen' }
  | { kind: 'coffee' }
  | { kind: 'pet' }

type Waypoint = { x: number; z: number }

type InternalWorkerBehavior = {
  key: string
  homeX: number
  homeZ: number
  homeYaw: number
  x: number
  z: number
  yaw: number
  mode: WorkerMotionMode
  destination: RoamDestinationKind | null
  waypoints: Waypoint[]
  lingerLeft: number
  cooldownLeft: number
  stridePhase: number
  waveRemaining: number
}

export type WorldBehaviorConfig = {
  coffeeBarPos: { x: number; z: number }
  bonsaiPos: { x: number; z: number }
  wallViewPos: { x: number; z: number }
  rearAisleZ: number
  hubRadius: number
}

function normalizeAngleDiff(target: number, current: number): number {
  let diff = (target - current) % (Math.PI * 2)
  if (diff > Math.PI) diff -= Math.PI * 2
  if (diff < -Math.PI) diff += Math.PI * 2
  return diff
}

function deterministicUnit(seed: number): number {
  const s = Math.sin(seed * 12.9898 + 78.233) * 43758.5453
  return s - Math.floor(s)
}

function moodForDestination(dest: RoamDestinationKind | null): { emoji: string; label: string } {
  if (dest === 'coffee') return { emoji: '☕', label: '接咖啡中' }
  if (dest === 'wallscreen') return { emoji: '📊', label: '查看大屏' }
  if (dest === 'bonsai') return { emoji: '🌱', label: '欣赏进化树' }
  if (dest === 'huddle') return { emoji: '📣', label: '全员早会' }
  return { emoji: '', label: '' }
}

/**
 * Pure TypeScript autonomous life controller:
 *  - Idle non-commander workers occasionally walk along clear aisles to the Coffee Bar,
 *    Wall Screen, or Evolution Bonsai and smoothly return to work the instant they are needed.
 *  - Autonomous Robo-Cat patrols the central promenade & aisles with playful hop reactions.
 *  - Smart Director schedules cinematic shots around live approvals, active tasks, and studio life.
 */
export class WorldBehaviorController {
  private readonly workers = new Map<string, InternalWorkerBehavior>()
  private config: WorldBehaviorConfig = {
    coffeeBarPos: { x: -3.85, z: -4.4 },
    bonsaiPos: { x: 3.85, z: -4.4 },
    wallViewPos: { x: 0, z: -4.1 },
    rearAisleZ: -3.8,
    hubRadius: 2.8,
  }
  private roamCounter = 0

  // Robo-Cat patrol state
  private catWaypoints: Waypoint[] = [
    { x: 0, z: 4.2 },
    { x: 1.5, z: 3.4 },
    { x: 3.4, z: -2.4 },
    { x: -3.4, z: -2.4 },
    { x: -1.5, z: 3.4 },
  ]
  private catIdx = 0
  private catX = 0.65
  private catZ = 4.2
  private catYaw = 0
  private catPauseLeft = 1.6
  private catStride = 0
  private catHopTimer = 0

  // Smart Director scheduler state
  private directorTimer = 0
  private lastShotId = ''

  // Boss Avatar patrol state
  private bossActive = false
  private bossX = 0
  private bossZ = 3.6
  private bossYaw = Math.PI
  private bossTarget: Waypoint | null = null
  private bossMoving = false
  private bossStride = 0
  private bossBounds = { minX: -9, maxX: 9, minZ: -6, maxZ: 7 }
  private hubCenter = { x: 0, z: 0 }
  private lastBossGreetedKey: string | null = null

  // All-Hands Huddle state (triggered by Shaniu's brass command bell)
  private huddleActive = false
  private huddleRemaining = 0

  public configure(bounds: WorldBounds, snapshot: WorldSnapshot, alcoves?: {
    coffeeBarPos: { x: number; z: number }
    bonsaiPos: { x: number; z: number }
    wallViewPos: { x: number; z: number }
  }) {
    const hubRoom = snapshot.rooms.find((r) => r.isHub || r.id === 'hub-core')
    const hubR = hubRoom ? Math.max(hubRoom.width, hubRoom.depth) * 0.48 + 0.72 : 2.9
    const rearAisleZ = Number((bounds.minRoomBackZ - 1.65).toFixed(2))
    const frontZ = Math.min(bounds.maxZ + 0.55, Math.max(hubR + 1.4, bounds.maxZ - 0.3))

    this.config = {
      coffeeBarPos: alcoves?.coffeeBarPos ?? { x: -3.85, z: rearAisleZ - 0.6 },
      bonsaiPos: alcoves?.bonsaiPos ?? { x: 3.85, z: rearAisleZ - 0.6 },
      wallViewPos: alcoves?.wallViewPos ?? { x: 0, z: rearAisleZ - 0.35 },
      rearAisleZ,
      hubRadius: hubR,
    }
    this.hubCenter = { x: hubRoom?.x ?? 0, z: hubRoom?.z ?? 0 }
    this.bossBounds = {
      minX: bounds.minX + 0.4,
      maxX: bounds.maxX - 0.4,
      minZ: rearAisleZ - 0.85,
      maxZ: bounds.maxZ + 0.75,
    }
    if (!this.bossActive) {
      this.bossX = this.hubCenter.x
      this.bossZ = Math.min(this.bossBounds.maxZ - 0.3, this.hubCenter.z + hubR + 0.9)
    }

    // Build clean obstacle-free Robo-Cat patrol loop around the circular Hub dais & promenade
    const cx = hubRoom?.x ?? 0
    const daisClear = hubR + 0.55
    this.catWaypoints = [
      { x: cx + 0.7, z: frontZ },
      { x: cx - 0.7, z: frontZ },
      { x: cx - 0.9, z: daisClear },
      { x: cx - daisClear, z: daisClear * 0.55 },
      { x: cx - daisClear, z: rearAisleZ },
      { x: cx, z: rearAisleZ + 0.15 },
      { x: cx + daisClear, z: rearAisleZ },
      { x: cx + daisClear, z: daisClear * 0.55 },
      { x: cx + 0.9, z: daisClear },
    ]
    if (this.catIdx >= this.catWaypoints.length) {
      this.catIdx = 0
    }
  }

  public syncWorkers(list: WorldWorker[], selectedKey: string | null) {
    const validKeys = new Set<string>()
    for (let i = 0; i < list.length; i += 1) {
      const w = list[i]
      validKeys.add(w.key)
      const existing = this.workers.get(w.key)
      const mustSit =
        Boolean(w.isHubCommander) || w.status !== 'idle' || w.key === selectedKey

      if (!existing) {
        this.workers.set(w.key, {
          key: w.key,
          homeX: w.x,
          homeZ: w.z,
          homeYaw: w.facingYaw,
          x: w.x,
          z: w.z,
          yaw: w.facingYaw,
          mode: 'seated',
          destination: null,
          waypoints: [],
          lingerLeft: 0,
          // Stagger initial idle timers so first strollers stand up naturally within 3-9s
          cooldownLeft: 3.5 + deterministicUnit(i + 1) * 14,
          stridePhase: i * 0.9,
          waveRemaining: 0,
        })
      } else {
        const homeMoved =
          Math.hypot(existing.homeX - w.x, existing.homeZ - w.z) > 0.15
        existing.homeX = w.x
        existing.homeZ = w.z
        existing.homeYaw = w.facingYaw
        if (homeMoved && existing.mode === 'seated') {
          existing.x = w.x
          existing.z = w.z
          existing.yaw = w.facingYaw
        }
        if (mustSit && existing.mode !== 'seated') {
          this.recallWorkerToDesk(existing)
        }
      }
    }

    for (const key of this.workers.keys()) {
      if (!validKeys.has(key)) {
        this.workers.delete(key)
      }
    }
  }

  public triggerWorkerWave(key: string, duration = 1.6) {
    const st = this.workers.get(key)
    if (!st) return
    st.waveRemaining = Math.max(st.waveRemaining, duration)
    if (st.mode !== 'seated') {
      this.recallWorkerToDesk(st)
    }
  }

  public triggerPetHop() {
    this.catHopTimer = 0.85
    this.catPauseLeft = Math.max(this.catPauseLeft, 1.5)
  }

  public setBossActive(active: boolean) {
    this.bossActive = active
    this.bossTarget = null
    this.bossMoving = false
    this.lastBossGreetedKey = null
    if (active) {
      this.bossX = this.hubCenter.x
      this.bossZ = Math.min(this.bossBounds.maxZ - 0.3, this.hubCenter.z + this.config.hubRadius + 0.9)
      this.bossYaw = Math.PI
    }
  }

  public isBossActive(): boolean {
    return this.bossActive
  }

  public setBossMoveTarget(x: number, z: number) {
    if (!this.bossActive) return
    const clampedX = Math.max(this.bossBounds.minX, Math.min(this.bossBounds.maxX, x))
    const clampedZ = Math.max(this.bossBounds.minZ, Math.min(this.bossBounds.maxZ, z))
    this.bossTarget = { x: clampedX, z: clampedZ }
  }

  public getBossPose(): BossPose {
    return {
      active: this.bossActive,
      x: this.bossX,
      z: this.bossZ,
      yaw: this.bossYaw,
      moving: this.bossMoving,
      stridePhase: this.bossStride,
    }
  }

  public findBossNearbyTarget(workers: WorldWorker[]): BossNearbyTarget | null {
    if (!this.bossActive) return null
    let best: BossNearbyTarget | null = null
    const consider = (cand: BossNearbyTarget) => {
      if (!best || cand.distance < best.distance) best = cand
    }

    for (const w of workers) {
      const pose = this.workers.get(w.key)
      const wx = pose ? pose.x : w.x
      const wz = pose ? pose.z : w.z
      const dist = Math.hypot(wx - this.bossX, wz - this.bossZ)
      const threshold = w.isHubCommander ? this.config.hubRadius + 1.45 : 2.35
      if (dist <= threshold) {
        consider({ kind: 'worker', key: w.key, name: w.name, distance: dist })
      }
    }

    const coffeeDist = Math.hypot(
      this.config.coffeeBarPos.x - this.bossX,
      this.config.coffeeBarPos.z - this.bossZ,
    )
    if (coffeeDist <= 2.0) {
      consider({ kind: 'coffee', name: '手冲咖啡角', distance: coffeeDist })
    }

    const bonsaiDist = Math.hypot(
      this.config.bonsaiPos.x - this.bossX,
      this.config.bonsaiPos.z - this.bossZ,
    )
    if (bonsaiDist <= 2.0) {
      consider({ kind: 'bonsai', name: '后脑进化温室', distance: bonsaiDist })
    }

    const wallDist = Math.hypot(
      this.config.wallViewPos.x - this.bossX,
      this.config.wallViewPos.z - this.bossZ,
    )
    if (wallDist <= 2.1) {
      consider({ kind: 'wallscreen', name: '任务态势大屏', distance: wallDist })
    }
    return best
  }

  public isHuddleActive(): boolean {
    return this.huddleActive
  }

  /**
   * Summons idle specialists into a crisp semi-circle huddle around Shaniu's Hub dais,
   * or dismisses them cleanly back to their workstations.
   */
  public setHuddleActive(active: boolean, list: WorldWorker[], selectedKey: string | null): number {
    this.huddleActive = active
    if (!active) {
      this.huddleRemaining = 0
      for (const st of this.workers.values()) {
        if (st.destination === 'huddle' && st.mode !== 'seated') {
          this.recallWorkerToDesk(st)
        }
      }
      return 0
    }

    this.huddleRemaining = 32
    const eligible = list.filter(
      (w) => !w.isHubCommander && w.status === 'idle' && w.key !== selectedKey,
    )
    const gathered = eligible.slice(0, 10)
    const radius = this.config.hubRadius + 0.85
    for (let i = 0; i < gathered.length; i += 1) {
      const w = gathered[i]
      const st = this.workers.get(w.key)
      if (!st) continue
      const u = gathered.length === 1 ? 0.5 : i / (gathered.length - 1)
      // Semi-circle spanning front & flanks of Shaniu's dais (-0.18*PI to +1.18*PI on +Z side)
      const angle = Math.PI * 0.12 + u * (Math.PI * 0.76)
      const tx = this.hubCenter.x + Math.cos(angle) * radius
      const tz = this.hubCenter.z + Math.sin(angle) * radius
      st.mode = 'walking_to'
      st.destination = 'huddle'
      st.waypoints = [
        { x: st.x, z: st.z + 0.75 },
        { x: tx, z: tz },
      ]
    }
    return gathered.length
  }

  public stepBoss(
    dt: number,
    input: { forward: number; right: number },
    workers: WorldWorker[],
  ): BossNearbyTarget | null {
    if (!this.bossActive) return null
    const speed = 3.15
    const hasKeyInput = Math.abs(input.forward) > 0.01 || Math.abs(input.right) > 0.01

    if (hasKeyInput) {
      this.bossTarget = null
      const len = Math.hypot(input.right, input.forward)
      const dx = (input.right / len) * speed * dt
      const dz = (input.forward / len) * speed * dt
      this.moveBossClamped(this.bossX + dx, this.bossZ + dz)
      const targetYaw = Math.atan2(dx, dz)
      this.bossYaw += normalizeAngleDiff(targetYaw, this.bossYaw) * Math.min(1, dt * 12)
      this.bossMoving = true
      this.bossStride += dt * 10.5
    } else if (this.bossTarget) {
      const dx = this.bossTarget.x - this.bossX
      const dz = this.bossTarget.z - this.bossZ
      const dist = Math.hypot(dx, dz)
      if (dist <= 0.12) {
        this.bossTarget = null
        this.bossMoving = false
      } else {
        const step = Math.min(dist, speed * dt)
        this.moveBossClamped(this.bossX + (dx / dist) * step, this.bossZ + (dz / dist) * step)
        const targetYaw = Math.atan2(dx, dz)
        this.bossYaw += normalizeAngleDiff(targetYaw, this.bossYaw) * Math.min(1, dt * 11)
        this.bossMoving = true
        this.bossStride += dt * 10.5
      }
    } else {
      this.bossMoving = false
    }

    const nearby = this.findBossNearbyTarget(workers)
    if (nearby?.kind === 'worker') {
      if (nearby.key !== this.lastBossGreetedKey) {
        this.lastBossGreetedKey = nearby.key
        const st = this.workers.get(nearby.key)
        if (st && st.mode === 'seated') {
          st.waveRemaining = Math.max(st.waveRemaining, 1.4)
        }
      }
    } else {
      this.lastBossGreetedKey = null
    }
    return nearby
  }

  private moveBossClamped(nextX: number, nextZ: number) {
    let x = Math.max(this.bossBounds.minX, Math.min(this.bossBounds.maxX, nextX))
    let z = Math.max(this.bossBounds.minZ, Math.min(this.bossBounds.maxZ, nextZ))
    // Keep Boss outside the elevated Hub circular dais cylinder cleanly
    const dx = x - this.hubCenter.x
    const dz = z - this.hubCenter.z
    const dist = Math.hypot(dx, dz)
    const minDist = this.config.hubRadius + 0.15
    if (dist > 0.001 && dist < minDist) {
      x = this.hubCenter.x + (dx / dist) * minDist
      z = this.hubCenter.z + (dz / dist) * minDist
    }
    this.bossX = x
    this.bossZ = z
  }

  public getPose(key: string): WorkerBehaviorPose | null {
    const st = this.workers.get(key)
    if (!st) return null
    const mood = st.mode === 'lingering' || st.mode === 'walking_to'
      ? moodForDestination(st.destination)
      : { emoji: '', label: '' }
    return {
      key: st.key,
      mode: st.mode,
      destination: st.destination,
      x: st.x,
      z: st.z,
      yaw: st.yaw,
      stridePhase: st.stridePhase,
      moodEmoji: mood.emoji,
      moodLabel: mood.label,
      waveRemaining: st.waveRemaining,
    }
  }

  public getCatPose(): RoboCatPose {
    const hop = this.catHopTimer > 0 ? Math.sin((this.catHopTimer / 0.85) * Math.PI) * 0.24 : 0
    return {
      x: this.catX,
      z: this.catZ,
      yaw: this.catYaw,
      moving: this.catPauseLeft <= 0,
      stridePhase: this.catStride,
      hopHeight: hop,
      curiousTilt: this.catPauseLeft > 0 ? Math.sin(this.catPauseLeft * 2.2) * 0.22 : 0,
    }
  }

  public getRoamingWorkers(): WorkerBehaviorPose[] {
    const out: WorkerBehaviorPose[] = []
    for (const st of this.workers.values()) {
      if (st.mode !== 'seated') {
        const pose = this.getPose(st.key)
        if (pose) out.push(pose)
      }
    }
    return out
  }

  public step(dt: number, list: WorldWorker[], selectedKey: string | null) {
    if (this.huddleActive) {
      this.huddleRemaining -= dt
      if (this.huddleRemaining <= 0) {
        this.setHuddleActive(false, list, selectedKey)
      }
    }

    const maxRoamers = list.length >= 10 ? 3 : list.length >= 4 ? 2 : 1
    let activeRoamers = 0
    for (const st of this.workers.values()) {
      if (st.mode !== 'seated') activeRoamers += 1
    }

    const byKey = new Map(list.map((w) => [w.key, w]))

    for (const st of this.workers.values()) {
      if (st.waveRemaining > 0) {
        st.waveRemaining = Math.max(0, st.waveRemaining - dt)
      }

      const worker = byKey.get(st.key)
      const eligibleToRoam =
        Boolean(worker) &&
        !worker!.isHubCommander &&
        worker!.status === 'idle' &&
        st.key !== selectedKey

      if (!eligibleToRoam && st.mode !== 'seated') {
        this.recallWorkerToDesk(st)
      }

      if (st.mode === 'seated') {
        st.x = st.homeX
        st.z = st.homeZ
        st.yaw = st.homeYaw
        if (eligibleToRoam && activeRoamers < maxRoamers) {
          st.cooldownLeft -= dt
          if (st.cooldownLeft <= 0) {
            this.startRoamTrip(st)
            activeRoamers += 1
          }
        }
        continue
      }

      if (st.mode === 'walking_to' || st.mode === 'returning') {
        const speed = !eligibleToRoam ? 2.6 : st.destination === 'huddle' ? 2.15 : 1.45
        const arrived = this.advanceAlongWaypoints(st, speed * dt)
        st.stridePhase += dt * (speed * 5.2)
        if (arrived) {
          if (st.mode === 'walking_to') {
            st.mode = 'lingering'
            if (st.destination === 'huddle') {
              st.lingerLeft = Math.max(6, this.huddleRemaining)
              // Face Shaniu at the center of the Hub dais
              st.yaw = Math.atan2(this.hubCenter.x - st.x, this.hubCenter.z - st.z)
              st.waveRemaining = 1.2
            } else {
              st.lingerLeft = 7.5 + deterministicUnit(++this.roamCounter) * 6.5
              // Face the coffee counter / wall screen / bonsai (-Z)
              st.yaw = Math.PI
            }
          } else {
            st.mode = 'seated'
            st.destination = null
            st.x = st.homeX
            st.z = st.homeZ
            st.yaw = st.homeYaw
            st.cooldownLeft = 14 + deterministicUnit(++this.roamCounter) * 16
          }
        }
        continue
      }

      if (st.mode === 'lingering') {
        st.lingerLeft -= dt
        if (st.lingerLeft <= 0) {
          this.recallWorkerToDesk(st)
        }
      }
    }

    this.stepRoboCat(dt)
  }

  /** Picks the next cinematic Smart Director shot on a steady cadence. */
  public pollDirectorShot(
    dt: number,
    snapshot: WorldSnapshot | null,
    forceImmediate = false,
  ): DirectorShot | null {
    if (!snapshot) return null
    this.directorTimer -= dt
    if (!forceImmediate && this.directorTimer > 0) return null
    this.directorTimer = 7.2

    const candidates: Array<{ id: string; shot: DirectorShot }> = []

    const approvals = snapshot.workers.filter((w) => w.status === 'approval')
    for (const w of approvals) {
      candidates.push({
        id: `appr:${w.key}`,
        shot: { kind: 'worker', key: w.key, priority: 'approval' },
      })
    }

    const working = snapshot.workers.filter((w) => w.status === 'working')
    for (const w of working.slice(0, 3)) {
      candidates.push({
        id: `work:${w.key}`,
        shot: { kind: 'worker', key: w.key, priority: 'working' },
      })
    }

    const hub = snapshot.workers.find((w) => w.isHubCommander)
    if (hub) {
      candidates.push({
        id: `hub:${hub.key}`,
        shot: { kind: 'worker', key: hub.key, priority: 'hub' },
      })
    }

    candidates.push({ id: 'wallscreen', shot: { kind: 'wallscreen' } })
    candidates.push({ id: 'coffee', shot: { kind: 'coffee' } })
    candidates.push({ id: 'pet', shot: { kind: 'pet' } })
    candidates.push({ id: 'overview', shot: { kind: 'overview' } })

    const idx = candidates.findIndex((c) => c.id === this.lastShotId)
    const next = candidates[(idx + 1) % candidates.length]
    this.lastShotId = next.id
    return next.shot
  }

  public resetDirectorTimer() {
    this.directorTimer = 0
  }

  private buildCorridorWaypoints(
    fromX: number,
    fromZ: number,
    toX: number,
    toZ: number,
    toRear: boolean,
  ): Waypoint[] {
    const daisSideX = (fromX >= 0 ? 1 : -1) * Math.max(3.3, this.config.hubRadius + 0.52)
    const frontPassZ = Math.max(fromZ + 0.95, this.config.hubRadius + 0.75)
    if (toRear) {
      const pts: Waypoint[] = [{ x: fromX, z: fromZ + 0.95 }]
      if (fromZ > 1.2) {
        pts.push({ x: daisSideX * 0.45, z: fromZ + 0.95 })
        pts.push({ x: daisSideX * 0.45, z: frontPassZ })
        pts.push({ x: daisSideX, z: frontPassZ })
      } else {
        pts.push({ x: daisSideX, z: fromZ + 0.95 })
      }
      pts.push({ x: daisSideX, z: this.config.rearAisleZ })
      pts.push({ x: toX, z: this.config.rearAisleZ })
      pts.push({ x: toX, z: toZ })
      return pts
    }
    const pts: Waypoint[] = [
      { x: fromX, z: this.config.rearAisleZ },
      { x: daisSideX, z: this.config.rearAisleZ },
    ]
    if (toZ > 1.2) {
      pts.push({ x: daisSideX, z: frontPassZ })
      pts.push({ x: daisSideX * 0.45, z: frontPassZ })
      pts.push({ x: daisSideX * 0.45, z: toZ + 0.95 })
    } else {
      pts.push({ x: daisSideX, z: toZ + 0.95 })
    }
    pts.push({ x: toX, z: toZ + 0.95 })
    pts.push({ x: toX, z: toZ })
    return pts
  }

  private startRoamTrip(st: InternalWorkerBehavior) {
    this.roamCounter += 1
    const destinations: RoamDestinationKind[] = ['coffee', 'wallscreen', 'bonsai']
    const dest = destinations[this.roamCounter % destinations.length]
    const spread = ((this.roamCounter % 3) - 1) * 0.42
    const target =
      dest === 'coffee'
        ? { x: this.config.coffeeBarPos.x + spread * 0.7, z: this.config.coffeeBarPos.z }
        : dest === 'bonsai'
          ? { x: this.config.bonsaiPos.x + spread * 0.7, z: this.config.bonsaiPos.z }
          : { x: this.config.wallViewPos.x + spread * 1.4, z: this.config.wallViewPos.z }

    st.mode = 'walking_to'
    st.destination = dest
    st.waypoints = this.buildCorridorWaypoints(st.homeX, st.homeZ, target.x, target.z, true)
  }

  private recallWorkerToDesk(st: InternalWorkerBehavior) {
    if (st.mode === 'returning' && st.waypoints.length > 0) return
    st.mode = 'returning'
    st.waypoints = this.buildCorridorWaypoints(st.x, st.z, st.homeX, st.homeZ, false)
  }

  private advanceAlongWaypoints(st: InternalWorkerBehavior, stepDist: number): boolean {
    let remaining = stepDist
    while (remaining > 0 && st.waypoints.length > 0) {
      const wp = st.waypoints[0]
      const dx = wp.x - st.x
      const dz = wp.z - st.z
      const dist = Math.hypot(dx, dz)
      if (dist <= 0.04) {
        st.x = wp.x
        st.z = wp.z
        st.waypoints.shift()
        continue
      }
      const targetYaw = Math.atan2(dx, dz)
      st.yaw += normalizeAngleDiff(targetYaw, st.yaw) * 0.25
      if (remaining >= dist) {
        st.x = wp.x
        st.z = wp.z
        remaining -= dist
        st.waypoints.shift()
      } else {
        st.x += (dx / dist) * remaining
        st.z += (dz / dist) * remaining
        remaining = 0
      }
    }
    return st.waypoints.length === 0
  }

  private stepRoboCat(dt: number) {
    if (this.catHopTimer > 0) {
      this.catHopTimer = Math.max(0, this.catHopTimer - dt)
    }
    if (this.catWaypoints.length === 0) return
    if (this.catPauseLeft > 0) {
      this.catPauseLeft = Math.max(0, this.catPauseLeft - dt)
      return
    }
    const target = this.catWaypoints[this.catIdx]
    const dx = target.x - this.catX
    const dz = target.z - this.catZ
    const dist = Math.hypot(dx, dz)
    const speed = 1.05
    if (dist <= 0.08) {
      this.catX = target.x
      this.catZ = target.z
      this.catIdx = (this.catIdx + 1) % this.catWaypoints.length
      this.catPauseLeft = 1.8 + deterministicUnit(this.catIdx + 7) * 2.6
      return
    }
    const desiredYaw = Math.atan2(dx, dz)
    this.catYaw += normalizeAngleDiff(desiredYaw, this.catYaw) * Math.min(1, dt * 6)
    const step = Math.min(dist, speed * dt)
    this.catX += (dx / dist) * step
    this.catZ += (dz / dist) * step
    this.catStride += dt * 7.5
  }
}
