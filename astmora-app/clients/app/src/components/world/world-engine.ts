import * as THREE from 'three'
import { OrbitControls } from 'three/examples/jsm/controls/OrbitControls.js'
import { RoomEnvironment } from 'three/examples/jsm/environments/RoomEnvironment.js'
import { RoundedBoxGeometry } from 'three/examples/jsm/geometries/RoundedBoxGeometry.js'

import {
  computeWorldBounds,
  type WorldBounds,
  type WorldLink,
  type WorldRack,
  type WorldRoom,
  type WorldSnapshot,
  type WorldWorker,
  type WorldWorkerStatus,
} from '@/lib/world-scene-model'
import {
  getWorldTheme,
  type WorldThemeId,
  type WorldThemeSpec,
} from '@/lib/world-themes'

export type ProjectedWorkerOverlay = {
  key: string
  x: number
  y: number
  visible: boolean
  distance: number
}

export type ProjectedRoomOverlay = {
  id: string
  x: number
  y: number
  visible: boolean
}

export type WorldEngineCallbacks = {
  onSelectWorker?: (key: string | null) => void
  onHoverWorker?: (key: string | null) => void
  onProject?: (items: ProjectedWorkerOverlay[]) => void
  onProjectRooms?: (items: ProjectedRoomOverlay[]) => void
}

type WorkerRig = {
  worker: WorldWorker
  root: THREE.Group
  charGroup: THREE.Group
  headGroup: THREE.Group
  leftArmPivot: THREE.Group
  rightArmPivot: THREE.Group
  diamondMesh: THREE.Mesh | null
  diamondRing: THREE.Mesh | null
  statusHalo: THREE.Mesh | null
  hoverRing: THREE.Mesh
  selectionRing: THREE.Mesh
  hitMesh: THREE.Mesh
  anchorLocal: THREE.Vector3
}

type LinkRig = {
  link: WorldLink
  curve: THREE.QuadraticBezierCurve3
  particles: THREE.Mesh[]
}

type FlyAnim = {
  startPos: THREE.Vector3
  startTarget: THREE.Vector3
  endPos: THREE.Vector3
  endTarget: THREE.Vector3
  startedAt: number
  durationMs: number
}

const FALLBACK_OVERVIEW_POS = new THREE.Vector3(3.6, 12.8, 19.2)
const FALLBACK_OVERVIEW_TARGET = new THREE.Vector3(0, 1.0, 0)

function easeInOutCubic(t: number): number {
  return t < 0.5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2
}

function isEditableFocused(): boolean {
  const active = document.activeElement
  if (!active || !(active instanceof HTMLElement)) return false
  const tag = active.tagName.toLowerCase()
  return (
    tag === 'input' ||
    tag === 'textarea' ||
    tag === 'select' ||
    active.isContentEditable
  )
}

function drawRoundedRect(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  w: number,
  h: number,
  r: number,
) {
  ctx.beginPath()
  ctx.moveTo(x + r, y)
  ctx.arcTo(x + w, y, x + w, y + h, r)
  ctx.arcTo(x + w, y + h, x, y + h, r)
  ctx.arcTo(x, y + h, x, y, r)
  ctx.arcTo(x, y, x + w, y, r)
  ctx.closePath()
}

export class AstmoraWorldEngine {
  private readonly container: HTMLElement
  private readonly callbacks: WorldEngineCallbacks
  private readonly renderer: THREE.WebGLRenderer
  private readonly scene: THREE.Scene
  private readonly camera: THREE.PerspectiveCamera
  private readonly controls: OrbitControls
  private readonly raycaster = new THREE.Raycaster()
  private readonly pointerNdc = new THREE.Vector2()
  private readonly projVec = new THREE.Vector3()

  private readonly maxAnisotropy: number
  private envTarget: THREE.WebGLRenderTarget | null = null

  private theme: WorldThemeSpec

  // Lighting & Atmosphere
  private readonly hemiLight: THREE.HemisphereLight
  private readonly keyLight: THREE.DirectionalLight
  private readonly fillLight: THREE.DirectionalLight
  private readonly rimLight: THREE.DirectionalLight
  private readonly skyMesh: THREE.Mesh
  private skyTex: THREE.CanvasTexture | null = null
  private readonly floorMesh: THREE.Mesh
  private floorTex: THREE.CanvasTexture | null = null

  // Scene hierarchy groups
  private readonly promenadeGroup = new THREE.Group()
  private readonly roomsGroup = new THREE.Group()
  private readonly workersGroup = new THREE.Group()
  private readonly racksGroup = new THREE.Group()
  private readonly linksGroup = new THREE.Group()

  // Reusable sculpted architectural & character geometries
  private readonly geoDeskTop = new RoundedBoxGeometry(1.62, 0.075, 0.86, 3, 0.025)
  private readonly geoDeskMat = new RoundedBoxGeometry(1.1, 0.01, 0.52, 2, 0.004)
  private readonly geoDeskLeg = new THREE.CylinderGeometry(0.024, 0.032, 0.68, 8)
  private readonly geoMonitorFrame = new RoundedBoxGeometry(0.98, 0.48, 0.05, 2, 0.016)
  private readonly geoMonitorScreen = new THREE.PlaneGeometry(0.91, 0.41)
  private readonly geoMonitorStand = new RoundedBoxGeometry(0.075, 0.24, 0.045, 2, 0.01)
  private readonly geoMonitorBase = new RoundedBoxGeometry(0.32, 0.024, 0.2, 2, 0.01)
  private readonly geoMonitorBias = new RoundedBoxGeometry(0.68, 0.035, 0.018, 2, 0.008)
  private readonly geoKeyboard = new RoundedBoxGeometry(0.46, 0.024, 0.16, 2, 0.008)
  private readonly geoMouse = new RoundedBoxGeometry(0.08, 0.024, 0.11, 2, 0.012)
  private readonly geoMug = new THREE.CylinderGeometry(0.052, 0.046, 0.12, 12)
  private readonly geoLampBase = new THREE.CylinderGeometry(0.075, 0.09, 0.022, 12)
  private readonly geoLampPole = new THREE.CylinderGeometry(0.013, 0.013, 0.32, 8)
  private readonly geoLampArm = new THREE.CylinderGeometry(0.011, 0.011, 0.22, 8)
  private readonly geoLampShade = new THREE.ConeGeometry(0.08, 0.1, 14)
  private readonly geoLampBulb = new THREE.SphereGeometry(0.038, 10, 8)

  private readonly geoChairSeat = new RoundedBoxGeometry(0.46, 0.07, 0.44, 2, 0.024)
  private readonly geoChairBack = new RoundedBoxGeometry(0.44, 0.46, 0.07, 2, 0.024)
  private readonly geoChairStem = new THREE.CylinderGeometry(0.034, 0.04, 0.4, 10)
  private readonly geoChairBase = new THREE.CylinderGeometry(0.22, 0.24, 0.032, 10)

  private readonly geoHead = new RoundedBoxGeometry(0.39, 0.37, 0.37, 3, 0.092)
  private readonly geoHair = new RoundedBoxGeometry(0.42, 0.13, 0.4, 3, 0.048)
  private readonly geoEye = new THREE.SphereGeometry(0.032, 10, 8)
  private readonly geoBlush = new THREE.SphereGeometry(0.028, 8, 6)
  private readonly geoTorso = new RoundedBoxGeometry(0.42, 0.45, 0.25, 3, 0.068)
  private readonly geoCollar = new RoundedBoxGeometry(0.3, 0.055, 0.26, 2, 0.02)
  private readonly geoBadgePlane = new THREE.PlaneGeometry(0.28, 0.16)
  private readonly geoArm = new RoundedBoxGeometry(0.125, 0.37, 0.135, 2, 0.048)
  private readonly geoLeg = new RoundedBoxGeometry(0.155, 0.31, 0.165, 2, 0.048)

  // Calm matte character accessories
  private readonly geoHeadband = new THREE.TorusGeometry(0.21, 0.02, 8, 20, Math.PI)
  private readonly geoEarCup = new THREE.CylinderGeometry(0.07, 0.07, 0.052, 12)
  private readonly geoGlassLens = new RoundedBoxGeometry(0.13, 0.09, 0.02, 2, 0.01)
  private readonly geoGlassBridge = new THREE.BoxGeometry(0.08, 0.018, 0.018)
  private readonly geoVisor = new RoundedBoxGeometry(0.38, 0.095, 0.13, 2, 0.028)
  private readonly geoCrownRing = new THREE.TorusGeometry(0.145, 0.02, 8, 18)
  private readonly geoCrownPeak = new THREE.ConeGeometry(0.042, 0.1, 6)
  private readonly geoCapCrown = new RoundedBoxGeometry(0.42, 0.125, 0.4, 3, 0.048)
  private readonly geoCapBrim = new RoundedBoxGeometry(0.35, 0.026, 0.18, 2, 0.01)

  // Minimalist status & link geometries
  private readonly geoDiamond = new THREE.OctahedronGeometry(0.17, 0)
  private readonly geoBeaconRing = new THREE.TorusGeometry(0.27, 0.014, 8, 28)
  private readonly geoStatusHalo = new THREE.RingGeometry(0.56, 0.66, 32)
  private readonly geoHoverRing = new THREE.RingGeometry(0.66, 0.73, 32)
  private readonly geoSelectRing = new THREE.RingGeometry(0.73, 0.86, 36)
  private readonly geoHit = new THREE.BoxGeometry(1.75, 2.3, 1.55)
  private readonly geoLinkPulse = new THREE.SphereGeometry(0.052, 10, 10)
  private readonly geoMonolith = new RoundedBoxGeometry(0.92, 2.05, 0.76, 3, 0.04)
  private readonly geoMonolithCap = new RoundedBoxGeometry(0.96, 0.06, 0.8, 2, 0.02)
  private readonly geoMonolithLed = new THREE.SphereGeometry(0.036, 10, 8)

  // Quiet organic plant geometries
  private readonly geoPot = new THREE.CylinderGeometry(0.18, 0.14, 0.32, 14)
  private readonly geoSoil = new THREE.CylinderGeometry(0.165, 0.165, 0.028, 12)
  private readonly geoStem = new THREE.CylinderGeometry(0.022, 0.028, 0.34, 8)
  private readonly geoLeafBig = new THREE.SphereGeometry(0.2, 12, 10)
  private readonly geoLeafMed = new THREE.SphereGeometry(0.145, 10, 8)

  // Theme-driven shared materials
  private readonly matDesk = new THREE.MeshStandardMaterial({ roughness: 0.7, metalness: 0.04 })
  private readonly matDeskMat = new THREE.MeshStandardMaterial({ roughness: 0.9, metalness: 0.02 })
  private readonly matLeg = new THREE.MeshStandardMaterial({ roughness: 0.45, metalness: 0.48 })
  private readonly matFrame = new THREE.MeshStandardMaterial({ roughness: 0.45, metalness: 0.38 })
  private readonly matPeriph = new THREE.MeshStandardMaterial({ color: 0x334155, roughness: 0.65, metalness: 0.12 })
  private readonly matMug = new THREE.MeshStandardMaterial({ roughness: 0.4, metalness: 0.04 })
  private readonly matChairFabric = new THREE.MeshStandardMaterial({ roughness: 0.84, metalness: 0.03 })
  private readonly matChairFrame = new THREE.MeshStandardMaterial({ roughness: 0.42, metalness: 0.52 })
  private readonly matEye = new THREE.MeshStandardMaterial({ color: 0x0f172a, roughness: 0.2, metalness: 0.08 })
  private readonly matBlush = new THREE.MeshBasicMaterial({ color: 0xfb7185, transparent: true, opacity: 0.35 })
  private readonly matPants = new THREE.MeshStandardMaterial({ color: 0x334155, roughness: 0.82 })
  private readonly matPot = new THREE.MeshStandardMaterial({ roughness: 0.78 })
  private readonly matSoil = new THREE.MeshStandardMaterial({ color: 0x4a392c, roughness: 0.96 })
  private readonly matStem = new THREE.MeshStandardMaterial({ color: 0x624f40, roughness: 0.9 })
  private readonly matLeaf = new THREE.MeshStandardMaterial({ roughness: 0.72 })
  private readonly matLeafAlt = new THREE.MeshStandardMaterial({ roughness: 0.7 })
  private readonly matLampMetal = new THREE.MeshStandardMaterial({ roughness: 0.35, metalness: 0.65 })
  private readonly matLampBulb = new THREE.MeshStandardMaterial({ roughness: 0.25 })
  private readonly matAccessoryDark = new THREE.MeshStandardMaterial({ color: 0x1e293b, roughness: 0.42, metalness: 0.38 })
  private readonly matShaniuGold = new THREE.MeshStandardMaterial({
    color: 0xc8963e,
    emissive: 0xb4822c,
    emissiveIntensity: 0.22,
    roughness: 0.28,
    metalness: 0.72,
  })
  private readonly matDiamond = new THREE.MeshStandardMaterial({
    color: 0xeab308,
    emissive: 0xd97706,
    emissiveIntensity: 0.75,
    roughness: 0.24,
    metalness: 0.35,
  })
  private readonly matBeaconRing = new THREE.MeshStandardMaterial({
    color: 0xf59e0b,
    emissive: 0xd97706,
    emissiveIntensity: 0.5,
    roughness: 0.3,
  })
  private readonly matHit = new THREE.MeshBasicMaterial({ visible: false })
  private readonly matRack = new THREE.MeshStandardMaterial({ roughness: 0.68, metalness: 0.14 })
  private readonly matRackTrim = new THREE.MeshStandardMaterial({ roughness: 0.55, metalness: 0.25 })

  // Screen & Badge caches
  private readonly badgeMaterials = new Map<string, THREE.MeshBasicMaterial>()
  private readonly badgeTextures = new Map<string, THREE.CanvasTexture>()
  private readonly screenMaterials = new Map<WorldWorkerStatus, THREE.MeshBasicMaterial>()
  private readonly workingScreenCanvas: HTMLCanvasElement
  private readonly workingScreenCtx: CanvasRenderingContext2D | null
  private workingScreenTex: THREE.CanvasTexture | null = null
  private lastWorkingScreenDraw = 0

  // Subtle side-screen telemetry for Shaniu's curved desk
  private commanderWingTex: THREE.CanvasTexture | null = null
  private hubCommanderHalo: THREE.Mesh | null = null

  private readonly disposableResources: Array<{ dispose: () => void }> = []

  private workerRigs: WorkerRig[] = []
  private linkRigs: LinkRig[] = []
  private roomAnchors: Array<{ id: string; pos: THREE.Vector3 }> = []
  private lastSnapshot: WorldSnapshot | null = null
  private lastBounds: WorldBounds | null = null
  private hasInitialFramed = false
  private lastModeFramed: 'live' | 'demo' | null = null
  private selectedKey: string | null = null
  private hoveredKey: string | null = null

  private active = true
  private autoCruise = false
  private rafId = 0
  private lastFrameTs = 0
  private lastRenderTs = 0
  private simTime = 0
  private lastUserInteractionAt = performance.now()
  private flyAnim: FlyAnim | null = null
  private pointerDownPos: { x: number; y: number } | null = null
  private readonly keysPressed = new Set<string>()
  private disposed = false

  private readonly resizeObserver: ResizeObserver

  constructor(
    container: HTMLElement,
    callbacks: WorldEngineCallbacks = {},
    initialThemeId: WorldThemeId = 'studio',
  ) {
    this.container = container
    this.callbacks = callbacks
    this.theme = getWorldTheme(initialThemeId)

    this.scene = new THREE.Scene()
    this.scene.background = new THREE.Color(this.theme.fogColor)
    this.scene.fog = new THREE.Fog(this.theme.fogColor, this.theme.fogNear, this.theme.fogFar)

    const width = Math.max(1, container.clientWidth)
    const height = Math.max(1, container.clientHeight)
    this.camera = new THREE.PerspectiveCamera(36, width / height, 0.2, 220)
    this.camera.position.copy(FALLBACK_OVERVIEW_POS)

    const dpr = Math.min(window.devicePixelRatio || 1, 2.5)
    this.renderer = new THREE.WebGLRenderer({
      antialias: true,
      powerPreference: 'high-performance',
      stencil: false,
    })
    this.renderer.setPixelRatio(dpr)
    this.renderer.setSize(width, height, false)
    this.renderer.outputColorSpace = THREE.SRGBColorSpace
    this.renderer.toneMapping = THREE.NeutralToneMapping
    this.renderer.toneMappingExposure = this.theme.toneMappingExposure
    this.renderer.shadowMap.enabled = true
    this.renderer.shadowMap.type = THREE.PCFSoftShadowMap
    this.maxAnisotropy = Math.min(16, this.renderer.capabilities.getMaxAnisotropy() || 4)
    this.renderer.domElement.style.width = '100%'
    this.renderer.domElement.style.height = '100%'
    this.renderer.domElement.style.display = 'block'
    this.container.appendChild(this.renderer.domElement)

    try {
      const pmrem = new THREE.PMREMGenerator(this.renderer)
      const envScene = new RoomEnvironment()
      this.envTarget = pmrem.fromScene(envScene, 0.04)
      envScene.dispose()
      pmrem.dispose()
      this.scene.environment = this.envTarget.texture
      this.scene.environmentIntensity = this.theme.envIntensity
    } catch {
      this.envTarget = null
    }

    this.controls = new OrbitControls(this.camera, this.renderer.domElement)
    this.controls.target.copy(FALLBACK_OVERVIEW_TARGET)
    this.controls.enableDamping = true
    this.controls.dampingFactor = 0.075
    this.controls.screenSpacePanning = false
    this.controls.minDistance = 5.5
    this.controls.maxDistance = 58
    this.controls.minPolarAngle = 0.2
    this.controls.maxPolarAngle = Math.PI * 0.455
    this.controls.mouseButtons = {
      LEFT: THREE.MOUSE.PAN,
      MIDDLE: THREE.MOUSE.DOLLY,
      RIGHT: THREE.MOUSE.ROTATE,
    }
    this.controls.addEventListener('start', () => {
      this.lastUserInteractionAt = performance.now()
      this.flyAnim = null
    })

    // Studio light rig
    this.hemiLight = new THREE.HemisphereLight(
      this.theme.hemiSky,
      this.theme.hemiGround,
      this.theme.hemiIntensity,
    )
    this.keyLight = new THREE.DirectionalLight(this.theme.keyColor, this.theme.keyIntensity)
    this.keyLight.position.set(...this.theme.keyPosition)
    this.keyLight.castShadow = true
    this.keyLight.shadow.mapSize.set(2048, 2048)
    this.keyLight.shadow.radius = 2
    this.keyLight.shadow.bias = -0.0005
    this.keyLight.shadow.normalBias = 0.025
    this.keyLight.shadow.camera.near = 1
    this.keyLight.shadow.camera.far = 96
    this.keyLight.shadow.camera.left = -22
    this.keyLight.shadow.camera.right = 22
    this.keyLight.shadow.camera.top = 22
    this.keyLight.shadow.camera.bottom = -22

    this.fillLight = new THREE.DirectionalLight(this.theme.fillColor, this.theme.fillIntensity)
    this.fillLight.position.set(...this.theme.fillPosition)

    this.rimLight = new THREE.DirectionalLight(this.theme.rimColor, this.theme.rimIntensity)
    this.rimLight.position.set(...this.theme.rimPosition)

    this.scene.add(this.hemiLight, this.keyLight, this.keyLight.target, this.fillLight, this.rimLight)

    // Atmospheric Sky Dome
    const skyGeo = new THREE.SphereGeometry(118, 32, 20)
    const skyMat = new THREE.MeshBasicMaterial({
      side: THREE.BackSide,
      depthWrite: false,
      fog: false,
    })
    this.skyMesh = new THREE.Mesh(skyGeo, skyMat)
    this.scene.add(this.skyMesh)

    // Smooth matte plaster / basalt floor (zero harsh grid clutter)
    const floorGeo = new THREE.PlaneGeometry(180, 180)
    const floorMat = new THREE.MeshStandardMaterial({
      color: 0xffffff,
      roughness: this.theme.floorRoughness,
      metalness: this.theme.floorMetalness,
    })
    this.floorMesh = new THREE.Mesh(floorGeo, floorMat)
    this.floorMesh.rotation.x = -Math.PI / 2
    this.floorMesh.position.y = -0.005
    this.floorMesh.receiveShadow = true
    this.scene.add(this.floorMesh)

    this.scene.add(
      this.promenadeGroup,
      this.roomsGroup,
      this.racksGroup,
      this.workersGroup,
      this.linksGroup,
    )

    this.workingScreenCanvas = document.createElement('canvas')
    this.workingScreenCanvas.width = 320
    this.workingScreenCanvas.height = 160
    this.workingScreenCtx = this.workingScreenCanvas.getContext('2d')

    this.syncThemeEnvironment()
    this.rebuildScreenMaterials()

    this.bindEvents()
    this.resizeObserver = new ResizeObserver(() => this.handleResize())
    this.resizeObserver.observe(this.container)
    this.scheduleFrame()
  }

  public getTheme(): WorldThemeId {
    return this.theme.id
  }

  public setTheme(themeId: WorldThemeId) {
    if (this.theme.id === themeId || this.disposed) return
    this.theme = getWorldTheme(themeId)

    this.clearSceneGroups()
    this.syncThemeEnvironment()
    this.rebuildScreenMaterials()
    if (this.lastSnapshot) {
      this.renderSnapshotScene(this.lastSnapshot)
    }
    this.renderNow()
  }

  private applyCrispTexture(tex: THREE.CanvasTexture): THREE.CanvasTexture {
    tex.colorSpace = THREE.SRGBColorSpace
    tex.anisotropy = this.maxAnisotropy
    tex.minFilter = THREE.LinearMipmapLinearFilter
    tex.magFilter = THREE.LinearFilter
    return tex
  }

  private createSkyTexture(theme: WorldThemeSpec): THREE.CanvasTexture {
    const canvas = document.createElement('canvas')
    canvas.width = 16
    canvas.height = 256
    const ctx = canvas.getContext('2d')
    if (ctx) {
      const grad = ctx.createLinearGradient(0, 0, 0, 256)
      grad.addColorStop(0.0, theme.skyTop)
      grad.addColorStop(0.42, theme.skyMid)
      grad.addColorStop(0.66, theme.skyHorizon)
      grad.addColorStop(1.0, theme.skyBottom)
      ctx.fillStyle = grad
      ctx.fillRect(0, 0, 16, 256)
    }
    const tex = new THREE.CanvasTexture(canvas)
    tex.colorSpace = THREE.SRGBColorSpace
    return tex
  }

  private createFloorTexture(theme: WorldThemeSpec): THREE.CanvasTexture {
    const size = 256
    const canvas = document.createElement('canvas')
    canvas.width = size
    canvas.height = size
    const ctx = canvas.getContext('2d')
    if (ctx) {
      ctx.fillStyle = theme.floorBase
      ctx.fillRect(0, 0, size, size)

      // Delicate organic stone / plaster grain only — clean calm ground
      for (let i = 0; i < 420; i += 1) {
        const px = (i * 157) % size
        const py = (i * 263) % size
        const r = (i % 2) + 0.8
        ctx.fillStyle = i % 2 === 0 ? theme.floorGrainA : theme.floorGrainB
        ctx.fillRect(px, py, r, r)
      }
    }

    const tex = new THREE.CanvasTexture(canvas)
    tex.colorSpace = THREE.SRGBColorSpace
    tex.wrapS = THREE.RepeatWrapping
    tex.wrapT = THREE.RepeatWrapping
    tex.repeat.set(42, 42)
    return this.applyCrispTexture(tex)
  }

  private syncThemeEnvironment() {
    const t = this.theme

    this.scene.background = new THREE.Color(t.fogColor)
    this.scene.fog = new THREE.Fog(t.fogColor, t.fogNear, t.fogFar)
    this.scene.environmentIntensity = t.envIntensity
    this.renderer.toneMappingExposure = t.toneMappingExposure

    this.hemiLight.color.set(t.hemiSky)
    this.hemiLight.groundColor.set(t.hemiGround)
    this.hemiLight.intensity = t.hemiIntensity

    this.keyLight.color.set(t.keyColor)
    this.keyLight.intensity = t.keyIntensity
    this.fillLight.color.set(t.fillColor)
    this.fillLight.intensity = t.fillIntensity
    this.fillLight.position.set(...t.fillPosition)
    this.rimLight.color.set(t.rimColor)
    this.rimLight.intensity = t.rimIntensity
    this.rimLight.position.set(...t.rimPosition)

    const nextSkyTex = this.createSkyTexture(t)
    const skyMat = this.skyMesh.material as THREE.MeshBasicMaterial
    skyMat.map = nextSkyTex
    skyMat.needsUpdate = true
    this.skyTex?.dispose()
    this.skyTex = nextSkyTex

    const nextFloorTex = this.createFloorTexture(t)
    const floorMat = this.floorMesh.material as THREE.MeshStandardMaterial
    floorMat.map = nextFloorTex
    floorMat.roughness = t.floorRoughness
    floorMat.metalness = t.floorMetalness
    floorMat.needsUpdate = true
    this.floorTex?.dispose()
    this.floorTex = nextFloorTex

    this.matDesk.color.set(t.deskTop)
    this.matDeskMat.color.set(t.deskMat)
    this.matLeg.color.set(t.deskLeg)
    this.matChairFabric.color.set(t.chairFabric)
    this.matChairFrame.color.set(t.chairFrame)
    this.matFrame.color.set(t.monitorFrame)
    this.matMug.color.set(t.mugColor)
    this.matPot.color.set(t.potColor)
    this.matLeaf.color.set(t.plantFoliage)
    this.matLeafAlt.color.set(t.plantFoliageAlt)
    this.matLampMetal.color.set(t.lampMetal)
    this.matLampBulb.color.set(t.deskLampEmissive)
    this.matLampBulb.emissive.set(t.deskLampEmissive)
    this.matLampBulb.emissiveIntensity = t.isLight ? 0.3 : 1.05
    this.matShaniuGold.color.set(t.shaniuGold)
    this.matShaniuGold.emissive.set(t.shaniuBronze)
    this.matShaniuGold.emissiveIntensity = t.isLight ? 0.14 : 0.35
    this.matRack.color.set(t.rackBody)
    this.matRackTrim.color.set(t.rackTrim)
  }

  private rebuildScreenMaterials() {
    for (const mat of this.screenMaterials.values()) {
      mat.map?.dispose()
      mat.dispose()
    }
    this.screenMaterials.clear()

    this.commanderWingTex?.dispose()
    this.commanderWingTex = this.createCommanderWingTex(this.theme)

    const workingTex = this.applyCrispTexture(new THREE.CanvasTexture(this.workingScreenCanvas))
    this.workingScreenTex = workingTex
    this.redrawWorkingScreen(this.simTime)
    this.screenMaterials.set('working', new THREE.MeshBasicMaterial({ map: workingTex }))

    this.screenMaterials.set(
      'approval',
      new THREE.MeshBasicMaterial({
        map: this.createStaticScreenTex('#d97706', '#fef3c7', '!', 'APPROVAL'),
      }),
    )
    this.screenMaterials.set(
      'error',
      new THREE.MeshBasicMaterial({
        map: this.createStaticScreenTex('#9f1239', '#ffe4e6', '!', 'ERROR'),
      }),
    )
    this.screenMaterials.set(
      'idle',
      new THREE.MeshBasicMaterial({
        map: this.createIdleScreenTex(this.theme),
      }),
    )
  }

  private createStaticScreenTex(
    bg: string,
    fg: string,
    glyph: string,
    sub: string,
  ): THREE.CanvasTexture {
    const canvas = document.createElement('canvas')
    canvas.width = 256
    canvas.height = 128
    const ctx = canvas.getContext('2d')
    if (ctx) {
      ctx.fillStyle = bg
      ctx.fillRect(0, 0, 256, 128)
      ctx.fillStyle = fg
      ctx.textAlign = 'center'
      ctx.textBaseline = 'middle'
      ctx.font = 'bold 54px ui-monospace, SFMono-Regular, Menlo, monospace'
      ctx.fillText(glyph, 128, 52)
      ctx.font = 'bold 16px ui-monospace, SFMono-Regular, Menlo, monospace'
      ctx.fillText(sub, 128, 100)
    }
    return this.applyCrispTexture(new THREE.CanvasTexture(canvas))
  }

  private createIdleScreenTex(theme: WorldThemeSpec): THREE.CanvasTexture {
    const canvas = document.createElement('canvas')
    canvas.width = 256
    canvas.height = 128
    const ctx = canvas.getContext('2d')
    if (ctx) {
      ctx.fillStyle = theme.idleScreenBg
      ctx.fillRect(0, 0, 256, 128)

      // Calm minimal standby dot — no glowing halo clutter
      ctx.fillStyle = theme.idleScreenAccent
      ctx.beginPath()
      ctx.arc(128, 56, 5, 0, Math.PI * 2)
      ctx.fill()

      ctx.fillStyle = theme.idleScreenSub
      ctx.fillRect(92, 76, 72, 3)
    }
    return this.applyCrispTexture(new THREE.CanvasTexture(canvas))
  }

  private createCommanderWingTex(theme: WorldThemeSpec): THREE.CanvasTexture {
    const canvas = document.createElement('canvas')
    canvas.width = 256
    canvas.height = 128
    const ctx = canvas.getContext('2d')
    if (ctx) {
      ctx.fillStyle = theme.workingScreenBg
      ctx.fillRect(0, 0, 256, 128)
      ctx.fillStyle = theme.workingScreenHeader
      ctx.fillRect(0, 0, 256, 20)
      ctx.fillStyle = theme.shaniuGold
      ctx.fillRect(10, 7, 36, 5)
      for (let i = 0; i < 4; i += 1) {
        ctx.fillStyle = i === 0 ? theme.workingScreenAccent : theme.workingScreenBarA
        drawRoundedRect(ctx, 14, 34 + i * 20, 70 + ((i * 41) % 130), 8, 4)
        ctx.fill()
      }
    }
    return this.applyCrispTexture(new THREE.CanvasTexture(canvas))
  }

  private redrawWorkingScreen(t: number) {
    const ctx = this.workingScreenCtx
    if (!ctx || !this.workingScreenTex) return
    const theme = this.theme

    ctx.fillStyle = theme.workingScreenBg
    ctx.fillRect(0, 0, 320, 160)
    ctx.fillStyle = theme.workingScreenHeader
    ctx.fillRect(0, 0, 320, 22)

    ctx.fillStyle = theme.workingScreenAccent
    ctx.font = 'bold 11px ui-monospace, Menlo, monospace'
    ctx.fillText('● ACTIVE', 12, 15)

    const phase = Math.floor(t * 4)
    const lengths = [138, 212, 108, 242, 174, 198, 126, 224]
    for (let row = 0; row < 5; row += 1) {
      const y = 36 + row * 21
      const idx = (row + phase) % lengths.length
      ctx.fillStyle =
        idx % 2 === 0 ? theme.workingScreenBarA : theme.workingScreenBarB
      drawRoundedRect(ctx, 16, y, lengths[idx], 8, 4)
      ctx.fill()
    }

    this.workingScreenTex.needsUpdate = true
  }

  private getBadgeMaterial(badge: string, shirtColor: string): THREE.MeshBasicMaterial {
    const key = `${this.theme.id}::${badge}::${shirtColor}`
    const existing = this.badgeMaterials.get(key)
    if (existing) return existing

    const canvas = document.createElement('canvas')
    canvas.width = 144
    canvas.height = 80
    const ctx = canvas.getContext('2d')
    if (ctx) {
      ctx.fillStyle = shirtColor
      ctx.fillRect(0, 0, 144, 80)
      ctx.fillStyle = 'rgba(15, 23, 42, 0.52)'
      drawRoundedRect(ctx, 18, 15, 108, 50, 10)
      ctx.fill()
      ctx.fillStyle = '#f8fafc'
      ctx.textAlign = 'center'
      ctx.textBaseline = 'middle'
      ctx.font = 'bold 32px ui-sans-serif, system-ui, sans-serif'
      ctx.fillText(badge.slice(0, 2), 72, 41)
    }
    const tex = this.applyCrispTexture(new THREE.CanvasTexture(canvas))
    const mat = new THREE.MeshBasicMaterial({ map: tex })
    this.badgeTextures.set(key, tex)
    this.badgeMaterials.set(key, mat)
    return mat
  }

  private createGroundPlaqueTexture(room: WorldRoom, isHubPlaque = false): THREE.CanvasTexture {
    const t = this.theme
    const canvas = document.createElement('canvas')
    canvas.width = 1024
    canvas.height = 256
    const ctx = canvas.getContext('2d')
    if (ctx) {
      ctx.fillStyle = isHubPlaque ? t.signBg : t.plaqueSubtleBg
      drawRoundedRect(ctx, 8, 8, 1008, 240, 28)
      ctx.fill()

      ctx.strokeStyle = isHubPlaque ? t.shaniuGold : t.signBorder
      ctx.lineWidth = isHubPlaque ? 8 : 5
      ctx.stroke()

      if (isHubPlaque) {
        ctx.fillStyle = t.shaniuGold
        drawRoundedRect(ctx, 36, 44, 16, 168, 8)
        ctx.fill()
      }

      ctx.fillStyle = t.signTitle
      ctx.textAlign = 'left'
      ctx.textBaseline = 'middle'
      ctx.font = 'bold 78px ui-sans-serif, system-ui, sans-serif'
      ctx.fillText(room.name.slice(0, 16), isHubPlaque ? 84 : 44, 96)

      ctx.fillStyle = isHubPlaque ? t.shaniuGold : t.signSub
      ctx.font = '600 44px ui-monospace, SFMono-Regular, Menlo, monospace'
      const stats = [
        `${room.workerCount} 工位`,
        room.workingCount > 0 ? `${room.workingCount} 工作中` : '待命',
      ]
      if (room.approvalCount > 0) stats.push(`${room.approvalCount} 待审批`)
      ctx.fillText(stats.join(' · '), isHubPlaque ? 84 : 44, 182)
    }
    return this.applyCrispTexture(new THREE.CanvasTexture(canvas))
  }

  private getSharedGeometries(): Set<THREE.BufferGeometry> {
    return new Set<THREE.BufferGeometry>([
      this.geoDeskTop,
      this.geoDeskMat,
      this.geoDeskLeg,
      this.geoMonitorFrame,
      this.geoMonitorScreen,
      this.geoMonitorStand,
      this.geoMonitorBase,
      this.geoMonitorBias,
      this.geoKeyboard,
      this.geoMouse,
      this.geoMug,
      this.geoLampBase,
      this.geoLampPole,
      this.geoLampArm,
      this.geoLampShade,
      this.geoLampBulb,
      this.geoChairSeat,
      this.geoChairBack,
      this.geoChairStem,
      this.geoChairBase,
      this.geoHead,
      this.geoHair,
      this.geoEye,
      this.geoBlush,
      this.geoTorso,
      this.geoCollar,
      this.geoBadgePlane,
      this.geoArm,
      this.geoLeg,
      this.geoHeadband,
      this.geoEarCup,
      this.geoGlassLens,
      this.geoGlassBridge,
      this.geoVisor,
      this.geoCrownRing,
      this.geoCrownPeak,
      this.geoCapCrown,
      this.geoCapBrim,
      this.geoDiamond,
      this.geoBeaconRing,
      this.geoStatusHalo,
      this.geoHoverRing,
      this.geoSelectRing,
      this.geoHit,
      this.geoLinkPulse,
      this.geoMonolith,
      this.geoMonolithCap,
      this.geoMonolithLed,
      this.geoPot,
      this.geoSoil,
      this.geoStem,
      this.geoLeafBig,
      this.geoLeafMed,
    ])
  }

  private getSharedMaterials(): Set<THREE.Material> {
    return new Set<THREE.Material>([
      this.matDesk,
      this.matDeskMat,
      this.matLeg,
      this.matFrame,
      this.matPeriph,
      this.matMug,
      this.matChairFabric,
      this.matChairFrame,
      this.matEye,
      this.matBlush,
      this.matPants,
      this.matPot,
      this.matSoil,
      this.matStem,
      this.matLeaf,
      this.matLeafAlt,
      this.matLampMetal,
      this.matLampBulb,
      this.matAccessoryDark,
      this.matShaniuGold,
      this.matDiamond,
      this.matBeaconRing,
      this.matHit,
      this.matRack,
      this.matRackTrim,
      ...this.screenMaterials.values(),
      ...this.badgeMaterials.values(),
    ])
  }

  private clearSceneGroups() {
    this.clearGroupDisposables(this.promenadeGroup)
    this.clearGroupDisposables(this.roomsGroup)
    this.clearGroupDisposables(this.workersGroup)
    this.clearGroupDisposables(this.racksGroup)
    this.clearGroupDisposables(this.linksGroup)
    this.workerRigs = []
    this.linkRigs = []
    this.roomAnchors = []
    this.hubCommanderHalo = null
  }

  private clearGroupDisposables(group: THREE.Group) {
    const sharedGeos = this.getSharedGeometries()
    const sharedMats = this.getSharedMaterials()
    const protectedTextures = new Set<THREE.Texture | null>([
      this.workingScreenTex,
      this.commanderWingTex,
    ])

    group.traverse((obj) => {
      if (
        obj instanceof THREE.Mesh ||
        obj instanceof THREE.Line ||
        obj instanceof THREE.LineSegments
      ) {
        if (!sharedGeos.has(obj.geometry)) {
          obj.geometry.dispose()
        }
        const mats = Array.isArray(obj.material) ? obj.material : [obj.material]
        for (const mat of mats) {
          if (sharedMats.has(mat)) continue
          const maybeMap = (mat as THREE.MeshBasicMaterial).map ?? null
          if (maybeMap && !protectedTextures.has(maybeMap)) {
            maybeMap.dispose()
          }
          mat.dispose()
        }
      }
    })
    group.clear()
  }

  public updateSnapshot(snapshot: WorldSnapshot) {
    this.lastSnapshot = snapshot
    const bounds = computeWorldBounds(snapshot)
    this.lastBounds = bounds
    this.fitShadowCamera(bounds)

    this.renderSnapshotScene(snapshot)

    if (!this.hasInitialFramed) {
      this.hasInitialFramed = true
      this.lastModeFramed = snapshot.mode
      this.snapToOverview(bounds)
    } else if (this.lastModeFramed !== snapshot.mode) {
      this.lastModeFramed = snapshot.mode
      const framing = this.computeOverviewFraming(bounds)
      this.startFly(framing.pos, framing.target, 700)
    }
  }

  private renderSnapshotScene(snapshot: WorldSnapshot) {
    this.clearSceneGroups()

    const bounds = this.lastBounds ?? computeWorldBounds(snapshot)
    const hubRoomIds = new Set(
      snapshot.rooms.filter((r) => r.isHub || r.id === 'hub-core').map((r) => r.id),
    )
    this.buildGrandPromenade(snapshot, bounds)
    this.buildRooms(snapshot.rooms)
    this.buildRacks(snapshot.racks)
    this.buildWorkers(snapshot.workers, hubRoomIds)
    this.buildLinks(snapshot.links, hubRoomIds)
    this.syncSelectionAndHoverRings()
    this.projectWorkers()
  }

  private fitShadowCamera(bounds: WorldBounds) {
    this.keyLight.target.position.set(bounds.centerX, 0, bounds.centerZ * 0.35)
    this.keyLight.target.updateMatrixWorld()

    const [kx, ky, kz] = this.theme.keyPosition
    this.keyLight.position.set(bounds.centerX + kx, ky, bounds.centerZ * 0.35 + kz)

    const halfX = Math.max(12, bounds.spanX * 0.56)
    const halfZ = Math.max(12, bounds.spanZ * 0.58)
    this.keyLight.shadow.camera.left = -halfX
    this.keyLight.shadow.camera.right = halfX
    this.keyLight.shadow.camera.top = halfZ
    this.keyLight.shadow.camera.bottom = -halfZ
    this.keyLight.shadow.camera.updateProjectionMatrix()
  }

  private computeOverviewFraming(bounds: WorldBounds): {
    pos: THREE.Vector3
    target: THREE.Vector3
  } {
    const hasHub = this.lastSnapshot?.rooms.some((r) => r.isHub || r.id === 'hub-core') ?? false
    const fovRad = THREE.MathUtils.degToRad(this.camera.fov)
    const aspect = Math.max(0.6, this.camera.aspect || 1.6)
    const hFovHalf = Math.atan(Math.tan(fovRad / 2) * aspect)
    const distByWidth = (bounds.spanX * 0.54) / Math.max(0.2, Math.tan(hFovHalf))
    const distByDepth = (bounds.spanZ * 0.54) / Math.max(0.2, Math.tan(fovRad / 2))
    const dist = THREE.MathUtils.clamp(Math.max(distByWidth, distByDepth, 13.5), 13.5, 31)

    if (hasHub) {
      const target = new THREE.Vector3(0, 1.05, bounds.centerZ * 0.22)
      const pos = new THREE.Vector3(
        target.x + dist * 0.16,
        Math.max(9.2, dist * 0.54),
        target.z + dist * 0.88,
      )
      return { pos, target }
    }

    const target = new THREE.Vector3(bounds.centerX, 1.0, bounds.centerZ * 0.4 + 0.4)
    const pos = new THREE.Vector3(
      target.x + dist * 0.2,
      Math.max(9.4, dist * 0.56),
      target.z + dist * 0.86,
    )
    return { pos, target }
  }

  private snapToOverview(bounds: WorldBounds) {
    const { pos, target } = this.computeOverviewFraming(bounds)
    this.flyAnim = null
    this.camera.position.copy(pos)
    this.controls.target.copy(target)
    this.controls.update()
    this.projectWorkers()
  }

  private buildGrandPromenade(snapshot: WorldSnapshot, bounds: WorldBounds) {
    const t = this.theme
    const hubRoom = snapshot.rooms.find((r) => r.isHub || r.id === 'hub-core')
    if (!hubRoom) return

    const hubRadius = Math.max(hubRoom.width, hubRoom.depth) * 0.48
    const hubEdgeZ = hubRoom.z + hubRadius + 0.5
    const frontZ = Math.max(hubEdgeZ + 2.4, bounds.maxZ + 0.8)
    const length = frontZ - hubEdgeZ

    // Single whisper-clean inlaid matte stone promenade slab (no neon strips or grid noise)
    const roadMat = new THREE.MeshStandardMaterial({
      color: t.promenadeSlab,
      roughness: 0.86,
      metalness: 0.02,
    })
    const road = new THREE.Mesh(
      new RoundedBoxGeometry(2.5, 0.026, length, 2, 0.01),
      roadMat,
    )
    road.position.set(0, 0.01, hubEdgeZ + length / 2)
    road.receiveShadow = true
    this.promenadeGroup.add(road)
  }

  private buildHubSanctuary(room: WorldRoom) {
    const t = this.theme
    const R = Math.max(room.width, room.depth) * 0.48
    const group = new THREE.Group()
    group.position.set(room.x, 0, room.z)

    // 1. Clean dual-tier elevated circular dais with strong riser/deck contrast (y = 0.48m)
    const riserMat = new THREE.MeshStandardMaterial({
      color: t.hubRiser,
      roughness: t.isLight ? 0.68 : 0.72,
      metalness: t.isLight ? 0.08 : 0.22,
    })
    const plinthMat = new THREE.MeshStandardMaterial({
      color: t.roomPlinth,
      roughness: t.isLight ? 0.72 : 0.74,
      metalness: t.isLight ? 0.03 : 0.14,
    })
    const deckMat = new THREE.MeshStandardMaterial({
      color: t.roomPlinth,
      roughness: 0.78,
      metalness: 0.04,
    })
    const lowerTier = new THREE.Mesh(new THREE.CylinderGeometry(R, R + 0.2, 0.24, 56), riserMat)
    lowerTier.position.y = 0.12
    lowerTier.castShadow = true
    lowerTier.receiveShadow = true

    const upperRadius = R * 0.86
    const upperTier = new THREE.Mesh(
      new THREE.CylinderGeometry(upperRadius, R * 0.92, 0.24, 56),
      deckMat,
    )
    upperTier.position.y = 0.36
    upperTier.castShadow = true
    upperTier.receiveShadow = true
    group.add(lowerTier, upperTier)

    // 2. Single whisper-thin champagne-gold architectural inlay ring flush on upper deck perimeter
    const deckInlay = new THREE.Mesh(
      new THREE.TorusGeometry(upperRadius - 0.04, 0.02, 8, 64),
      this.matShaniuGold,
    )
    deckInlay.rotation.x = Math.PI / 2
    deckInlay.position.y = 0.482
    group.add(deckInlay)

    // 3. Clean 2-step front stone stairs (+Z)
    const step1 = new THREE.Mesh(new RoundedBoxGeometry(2.4, 0.16, 0.46, 2, 0.03), riserMat)
    step1.position.set(0, 0.08, R + 0.16)
    step1.castShadow = true
    step1.receiveShadow = true
    const step2 = new THREE.Mesh(new RoundedBoxGeometry(2.0, 0.16, 0.42, 2, 0.03), plinthMat)
    step2.position.set(0, 0.24, R * 0.91)
    step2.castShadow = true
    step2.receiveShadow = true
    group.add(step1, step2)

    // 4. Low beveled solid curved stone rear parapet (0.66m tall crescent, open sightline)
    const arcR = upperRadius * 0.94
    const innerR = arcR - 0.075
    const outerR = arcR + 0.075
    const startA = Math.PI * 0.12
    const endA = Math.PI * 0.88
    const crescent = new THREE.Shape()
    crescent.absarc(0, 0, outerR, startA, endA, false)
    crescent.lineTo(Math.cos(endA) * innerR, Math.sin(endA) * innerR)
    crescent.absarc(0, 0, innerR, endA, startA, true)
    crescent.closePath()

    const parapetGeo = new THREE.ExtrudeGeometry(crescent, {
      depth: 0.64,
      bevelEnabled: true,
      bevelThickness: 0.02,
      bevelSize: 0.02,
      bevelSegments: 2,
      curveSegments: 28,
    })
    const parapetMat = new THREE.MeshStandardMaterial({
      color: t.roomParapet,
      roughness: 0.78,
      metalness: 0.04,
    })
    const parapet = new THREE.Mesh(parapetGeo, parapetMat)
    parapet.rotation.x = -Math.PI / 2
    parapet.position.y = 0.48
    parapet.castShadow = true
    parapet.receiveShadow = true
    group.add(parapet)

    // 5. Crisp 36-deg angled HiDPI museum plaque in front of the stairs
    const tiltAngle = 0.63
    const plaqueStand = new THREE.Mesh(
      new RoundedBoxGeometry(1.94, 0.08, 0.48, 2, 0.02),
      riserMat,
    )
    plaqueStand.position.set(0, 0.14, R + 0.84)
    plaqueStand.rotation.x = tiltAngle
    plaqueStand.castShadow = true
    plaqueStand.receiveShadow = true
    const plaqueTex = this.createGroundPlaqueTexture(room, true)
    const plaqueFace = new THREE.Mesh(
      new THREE.PlaneGeometry(1.82, 0.455),
      new THREE.MeshBasicMaterial({ map: plaqueTex }),
    )
    plaqueFace.position.set(0, 0.14 + Math.cos(tiltAngle) * 0.044, R + 0.84 + Math.sin(tiltAngle) * 0.044)
    plaqueFace.rotation.x = -Math.PI / 2 + tiltAngle
    group.add(plaqueStand, plaqueFace)

    // 6. Flanking quiet potted plants on rear arc corners
    const cornerDist = upperRadius * 0.74
    for (const angle of [Math.PI * 0.78, Math.PI * 0.22]) {
      const plantGroup = this.createPlantGroup()
      plantGroup.position.set(Math.cos(angle) * cornerDist, 0.48, -Math.sin(angle) * cornerDist)
      group.add(plantGroup)
    }

    this.roomsGroup.add(group)
  }

  private createPlantGroup(): THREE.Group {
    const plantGroup = new THREE.Group()
    const pot = new THREE.Mesh(this.geoPot, this.matPot)
    pot.position.y = 0.16
    pot.castShadow = true
    pot.receiveShadow = true
    const soil = new THREE.Mesh(this.geoSoil, this.matSoil)
    soil.position.y = 0.315
    const stem = new THREE.Mesh(this.geoStem, this.matStem)
    stem.position.y = 0.48
    const leaf1 = new THREE.Mesh(this.geoLeafBig, this.matLeaf)
    leaf1.position.set(0, 0.69, 0)
    leaf1.castShadow = true
    const leaf2 = new THREE.Mesh(this.geoLeafMed, this.matLeafAlt)
    leaf2.position.set(-0.13, 0.61, 0.06)
    leaf2.castShadow = true
    const leaf3 = new THREE.Mesh(this.geoLeafMed, this.matLeaf)
    leaf3.position.set(0.12, 0.64, -0.05)
    leaf3.castShadow = true
    plantGroup.add(pot, soil, stem, leaf1, leaf2, leaf3)
    return plantGroup
  }

  private buildRooms(rooms: WorldRoom[]) {
    const t = this.theme
    for (const room of rooms) {
      if (room.isHub || room.id === 'hub-core') {
        this.buildHubSanctuary(room)
        continue
      }
      const group = new THREE.Group()
      group.position.set(room.x, 0, room.z)

      // 1. Open, wall-free chamfered matte architectural island slab + crisp hairline outline
      const plinthGeo = new RoundedBoxGeometry(room.width, 0.14, room.depth, 3, 0.045)
      const plinthMat = new THREE.MeshStandardMaterial({
        color: t.roomPlinth,
        roughness: t.isLight ? 0.78 : 0.76,
        metalness: t.isLight ? 0.02 : 0.1,
      })
      const plinth = new THREE.Mesh(plinthGeo, plinthMat)
      plinth.position.y = 0.07
      plinth.castShadow = true
      plinth.receiveShadow = true
      const outlineGeo = new THREE.EdgesGeometry(plinthGeo, 28)
      const outlineMat = new THREE.LineBasicMaterial({
        color: t.islandOutline,
        transparent: true,
        opacity: t.isLight ? 0.65 : 0.72,
      })
      const outline = new THREE.LineSegments(outlineGeo, outlineMat)
      outline.position.copy(plinth.position)
      group.add(plinth, outline)

      // 2. Subtle inset acoustic rug pad
      const rugGeo = new RoundedBoxGeometry(room.width - 0.52, 0.016, room.depth - 0.52, 2, 0.03)
      const rugMat = new THREE.MeshStandardMaterial({
        color: t.roomRugBase,
        roughness: 0.94,
        metalness: 0.01,
      })
      const rug = new THREE.Mesh(rugGeo, rugMat)
      rug.position.y = 0.142
      rug.receiveShadow = true
      group.add(rug)

      // 3. Angled (36-deg) HiDPI museum ground plaque at front-left corner of island
      const tiltAngle = 0.63
      const plaqueX = -room.width / 2 + 0.86
      const plaqueZ = room.depth / 2 - 0.22
      const standMat = new THREE.MeshStandardMaterial({
        color: t.islandOutline,
        roughness: 0.7,
        metalness: 0.12,
      })
      const plaqueStand = new THREE.Mesh(
        new RoundedBoxGeometry(1.48, 0.06, 0.38, 2, 0.015),
        standMat,
      )
      plaqueStand.position.set(plaqueX, 0.18, plaqueZ)
      plaqueStand.rotation.x = tiltAngle
      plaqueStand.castShadow = true
      const plaqueTex = this.createGroundPlaqueTexture(room, false)
      const plaqueFace = new THREE.Mesh(
        new THREE.PlaneGeometry(1.4, 0.35),
        new THREE.MeshBasicMaterial({ map: plaqueTex }),
      )
      plaqueFace.position.set(
        plaqueX,
        0.18 + Math.cos(tiltAngle) * 0.033,
        plaqueZ + Math.sin(tiltAngle) * 0.033,
      )
      plaqueFace.rotation.x = -Math.PI / 2 + tiltAngle
      group.add(plaqueStand, plaqueFace)

      // Record front-center 2D overlay anchor for native crisp room captions
      this.roomAnchors.push({
        id: room.id,
        pos: new THREE.Vector3(room.x, 0.22, room.z + room.depth / 2 + 0.14),
      })

      // 4. Status-only hairline front indicator (silent when idle)
      if (room.approvalCount > 0 || room.workingCount > 0) {
        const indColor = room.approvalCount > 0 ? 0xf59e0b : 0x10b981
        const indMat = new THREE.MeshStandardMaterial({
          color: indColor,
          emissive: indColor,
          emissiveIntensity: t.isLight ? 0.25 : 0.85,
          roughness: 0.35,
        })
        const ind = new THREE.Mesh(
          new THREE.BoxGeometry(Math.min(1.6, room.width * 0.4), 0.022, 0.045),
          indMat,
        )
        ind.position.set(0.35, 0.135, room.depth / 2 - 0.02)
        group.add(ind)
      }

      // 5. Single quiet corner plant in back-left corner
      const plant = this.createPlantGroup()
      plant.position.set(-room.width / 2 + 0.36, 0.14, -room.depth / 2 + 0.38)
      group.add(plant)

      this.roomsGroup.add(group)
    }
  }

  private buildRacks(racks: WorldRack[]) {
    const t = this.theme
    for (const rack of racks) {
      const group = new THREE.Group()
      group.position.set(rack.x, 0, rack.z)

      // Quiet matte architectural monolith pillar
      const body = new THREE.Mesh(this.geoMonolith, this.matRack)
      body.position.y = 1.025
      body.castShadow = true
      body.receiveShadow = true
      group.add(body)

      const cap = new THREE.Mesh(this.geoMonolithCap, this.matRackTrim)
      cap.position.y = 2.06
      group.add(cap)

      // Single tiny quiet status dot
      const ledColor = rack.online ? 0x10b981 : 0x64748b
      const ledMat = new THREE.MeshStandardMaterial({
        color: ledColor,
        emissive: ledColor,
        emissiveIntensity: rack.online ? (t.isLight ? 0.3 : 1.0) : 0.05,
      })
      const led = new THREE.Mesh(this.geoMonolithLed, ledMat)
      led.position.set(-0.3, 1.84, 0.38)
      group.add(led)

      // Clean subtle engraved nameplate
      const labelCanvas = document.createElement('canvas')
      labelCanvas.width = 256
      labelCanvas.height = 48
      const ctx = labelCanvas.getContext('2d')
      if (ctx) {
        ctx.fillStyle = t.signBg
        ctx.fillRect(0, 0, 256, 48)
        ctx.fillStyle = t.signTitle
        ctx.font = '600 20px ui-monospace, Menlo, monospace'
        ctx.textBaseline = 'middle'
        ctx.fillText(rack.name.slice(0, 14), 18, 24)
      }
      const labelTex = this.applyCrispTexture(new THREE.CanvasTexture(labelCanvas))
      const labelMesh = new THREE.Mesh(
        new THREE.PlaneGeometry(0.76, 0.145),
        new THREE.MeshBasicMaterial({ map: labelTex }),
      )
      labelMesh.position.set(0.06, 1.84, 0.386)
      group.add(labelMesh)

      this.racksGroup.add(group)
    }
  }

  private buildAccessory(headGroup: THREE.Group, worker: WorldWorker) {
    const acc = worker.accessory ?? 'none'
    if (acc === 'none') return

    if (acc === 'headphones') {
      const band = new THREE.Mesh(this.geoHeadband, this.matAccessoryDark)
      band.position.set(0, 0.04, 0)
      const leftCup = new THREE.Mesh(this.geoEarCup, this.matAccessoryDark)
      leftCup.rotation.z = Math.PI / 2
      leftCup.position.set(-0.21, 0, 0)
      const rightCup = new THREE.Mesh(this.geoEarCup, this.matAccessoryDark)
      rightCup.rotation.z = Math.PI / 2
      rightCup.position.set(0.21, 0, 0)
      headGroup.add(band, leftCup, rightCup)
    } else if (acc === 'glasses') {
      const leftLens = new THREE.Mesh(this.geoGlassLens, this.matAccessoryDark)
      leftLens.position.set(-0.085, 0.02, 0.188)
      const rightLens = new THREE.Mesh(this.geoGlassLens, this.matAccessoryDark)
      rightLens.position.set(0.085, 0.02, 0.188)
      const bridge = new THREE.Mesh(this.geoGlassBridge, this.matAccessoryDark)
      bridge.position.set(0, 0.03, 0.19)
      headGroup.add(leftLens, rightLens, bridge)
    } else if (acc === 'visor') {
      const visor = new THREE.Mesh(this.geoVisor, this.matAccessoryDark)
      visor.position.set(0, 0.03, 0.145)
      headGroup.add(visor)
    } else if (acc === 'crown') {
      const ring = new THREE.Mesh(this.geoCrownRing, this.matShaniuGold)
      ring.rotation.x = Math.PI / 2
      ring.position.set(0, 0.245, 0)
      const peakFront = new THREE.Mesh(this.geoCrownPeak, this.matShaniuGold)
      peakFront.position.set(0, 0.3, 0.135)
      const peakLeft = new THREE.Mesh(this.geoCrownPeak, this.matShaniuGold)
      peakLeft.position.set(-0.115, 0.3, -0.065)
      const peakRight = new THREE.Mesh(this.geoCrownPeak, this.matShaniuGold)
      peakRight.position.set(0.115, 0.3, -0.065)
      headGroup.add(ring, peakFront, peakLeft, peakRight)
    } else if (acc === 'cap') {
      const capMat = new THREE.MeshStandardMaterial({ color: worker.shirtColor, roughness: 0.78 })
      const crown = new THREE.Mesh(this.geoCapCrown, capMat)
      crown.position.set(0, 0.17, -0.015)
      const brim = new THREE.Mesh(this.geoCapBrim, capMat)
      brim.position.set(0, 0.12, 0.215)
      headGroup.add(crown, brim)
    }
  }

  private buildWorkers(workers: WorldWorker[], hubRoomIds: Set<string>) {
    const t = this.theme
    for (const worker of workers) {
      const inHubSanctuary = hubRoomIds.has(worker.roomId)
      const deckY = inHubSanctuary ? 0.48 : 0.14
      const isCommander = Boolean(worker.isHubCommander)
      const root = new THREE.Group()
      root.position.set(worker.x, deckY, worker.z)
      root.rotation.y = worker.facingYaw

      // Desk top + dark slate mat + 4 tapered legs
      const deskTop = new THREE.Mesh(this.geoDeskTop, this.matDesk)
      deskTop.position.set(0, 0.72, -0.05)
      deskTop.castShadow = true
      deskTop.receiveShadow = true
      root.add(deskTop)

      const deskMat = new THREE.Mesh(this.geoDeskMat, this.matDeskMat)
      deskMat.position.set(isCommander ? 0 : 0.08, 0.762, 0.04)
      deskMat.receiveShadow = true
      root.add(deskMat)

      const legOffsets: Array<[number, number]> = [
        [-0.7, -0.39],
        [0.7, -0.39],
        [-0.7, 0.27],
        [0.7, 0.27],
      ]
      for (const [lx, lz] of legOffsets) {
        const leg = new THREE.Mesh(this.geoDeskLeg, this.matLeg)
        leg.position.set(lx, 0.34, lz)
        leg.castShadow = true
        root.add(leg)
      }

      if (isCommander) {
        // Curved 3-segment warm architectural command console for 傻妞
        const wingGeo = new RoundedBoxGeometry(0.7, 0.072, 0.52, 3, 0.022)
        for (const dir of [-1, 1] as const) {
          const wingGroup = new THREE.Group()
          wingGroup.position.set(dir * 0.96, 0, 0.14)
          wingGroup.rotation.y = -dir * 0.42
          const wingTop = new THREE.Mesh(wingGeo, this.matDesk)
          wingTop.position.y = 0.72
          wingTop.castShadow = true
          wingTop.receiveShadow = true
          const outerLeg = new THREE.Mesh(this.geoDeskLeg, this.matLeg)
          outerLeg.position.set(dir * 0.24, 0.34, 0.1)
          outerLeg.castShadow = true
          wingGroup.add(wingTop, outerLeg)
          root.add(wingGroup)
        }
      }

      // Warm minimalist desk lamp in obsidian night mode only (studio daylight stays airy & crisp)
      if (!t.isLight) {
        const lampGroup = new THREE.Group()
        lampGroup.position.set(isCommander ? 0.62 : 0.65, 0.755, -0.29)
        const lBase = new THREE.Mesh(this.geoLampBase, this.matLampMetal)
        lBase.position.y = 0.011
        const lPole = new THREE.Mesh(this.geoLampPole, this.matLampMetal)
        lPole.position.y = 0.16
        lPole.rotation.z = 0.18
        const lArm = new THREE.Mesh(this.geoLampArm, this.matLampMetal)
        lArm.position.set(-0.085, 0.32, 0.04)
        lArm.rotation.z = 1.05
        const lShade = new THREE.Mesh(this.geoLampShade, this.matLampMetal)
        lShade.position.set(-0.17, 0.29, 0.07)
        lShade.rotation.z = 0.45
        const lBulb = new THREE.Mesh(this.geoLampBulb, this.matLampBulb)
        lBulb.position.set(-0.18, 0.255, 0.07)
        lampGroup.add(lBase, lPole, lArm, lShade, lBulb)
        root.add(lampGroup)
      }

      // Monitor(s) — bias light only when active/approval/error
      const screenMat =
        this.screenMaterials.get(worker.status) ?? this.screenMaterials.get('idle')!

      if (isCommander) {
        const centerMon = new THREE.Group()
        centerMon.position.set(0, 1.04, -0.27)
        const cFrame = new THREE.Mesh(this.geoMonitorFrame, this.matFrame)
        cFrame.castShadow = true
        const cScreen = new THREE.Mesh(this.geoMonitorScreen, screenMat)
        cScreen.position.z = 0.027
        const cStand = new THREE.Mesh(this.geoMonitorStand, this.matChairFrame)
        cStand.position.set(0, -0.22, -0.028)
        const cBase = new THREE.Mesh(this.geoMonitorBase, this.matChairFrame)
        cBase.position.set(0, -0.26, -0.02)
        centerMon.add(cFrame, cScreen, cStand, cBase)
        root.add(centerMon)

        const sideFrameGeo = new RoundedBoxGeometry(0.7, 0.42, 0.046, 2, 0.015)
        const sideScreenGeo = new THREE.PlaneGeometry(0.64, 0.36)
        const sideMat = this.commanderWingTex
          ? new THREE.MeshBasicMaterial({ map: this.commanderWingTex })
          : screenMat
        for (const [sx, syaw] of [
          [-0.82, 0.44],
          [0.82, -0.44],
        ] as const) {
          const sMon = new THREE.Group()
          sMon.position.set(sx, 1.02, -0.04)
          sMon.rotation.y = syaw
          const sFrame = new THREE.Mesh(sideFrameGeo, this.matFrame)
          sFrame.castShadow = true
          const sScreen = new THREE.Mesh(sideScreenGeo, sideMat)
          sScreen.position.z = 0.025
          const sStand = new THREE.Mesh(this.geoMonitorStand, this.matChairFrame)
          sStand.position.set(0, -0.21, -0.025)
          sMon.add(sFrame, sScreen, sStand)
          root.add(sMon)
        }
      } else {
        const monitorGroup = new THREE.Group()
        monitorGroup.position.set(-0.22, 1.01, -0.24)
        monitorGroup.rotation.y = 0.2
        const frame = new THREE.Mesh(this.geoMonitorFrame, this.matFrame)
        frame.castShadow = true
        const screen = new THREE.Mesh(this.geoMonitorScreen, screenMat)
        screen.position.z = 0.027
        const stand = new THREE.Mesh(this.geoMonitorStand, this.matChairFrame)
        stand.position.set(0, -0.22, -0.028)
        const mBase = new THREE.Mesh(this.geoMonitorBase, this.matChairFrame)
        mBase.position.set(0, -0.26, -0.02)
        monitorGroup.add(frame, screen, stand, mBase)

        if (worker.status !== 'idle') {
          const biasColor =
            worker.status === 'approval'
              ? 0xf59e0b
              : worker.status === 'error'
                ? 0xf43f5e
                : 0x10b981
          const biasMat = new THREE.MeshStandardMaterial({
            color: biasColor,
            emissive: biasColor,
            emissiveIntensity: t.isLight ? 0.35 : 1.0,
          })
          const biasBar = new THREE.Mesh(this.geoMonitorBias, biasMat)
          biasBar.position.set(0, 0.02, -0.03)
          monitorGroup.add(biasBar)
        }
        root.add(monitorGroup)
      }

      // Clean peripherals: keyboard + mouse + ceramic mug (no RGB strips)
      const kb = new THREE.Mesh(this.geoKeyboard, this.matPeriph)
      kb.position.set(isCommander ? 0 : 0.14, 0.778, 0.06)
      const mouse = new THREE.Mesh(this.geoMouse, this.matPeriph)
      mouse.position.set(isCommander ? 0.36 : 0.48, 0.778, 0.08)
      const mug = new THREE.Mesh(this.geoMug, this.matMug)
      mug.position.set(-0.6, 0.818, 0.14)
      mug.castShadow = true
      root.add(kb, mouse, mug)

      // Ergonomic office chair
      const charX = isCommander ? 0 : 0.22
      const chair = new THREE.Group()
      chair.position.set(charX, 0, 0.42)
      chair.rotation.y = isCommander ? 0 : -0.22
      const seat = new THREE.Mesh(this.geoChairSeat, this.matChairFabric)
      seat.position.y = 0.44
      seat.castShadow = true
      const cBack = new THREE.Mesh(this.geoChairBack, this.matChairFabric)
      cBack.position.set(0, 0.72, 0.19)
      cBack.castShadow = true
      const stem = new THREE.Mesh(this.geoChairStem, this.matChairFrame)
      stem.position.y = 0.22
      const cBase = new THREE.Mesh(this.geoChairBase, this.matChairFrame)
      cBase.position.y = 0.02
      chair.add(seat, cBack, stem, cBase)
      root.add(chair)

      // Designer-Toy Character seated cleanly
      const charGroup = new THREE.Group()
      charGroup.position.set(charX, 0.47, 0.36)
      charGroup.rotation.y = isCommander ? 0 : -0.2
      if (isCommander) {
        charGroup.scale.setScalar(1.16)
      }

      const shirtMat = new THREE.MeshStandardMaterial({ color: worker.shirtColor, roughness: 0.74 })
      const skinMat = new THREE.MeshStandardMaterial({ color: worker.skinColor, roughness: 0.72 })
      const hairMat = new THREE.MeshStandardMaterial({ color: worker.hairColor, roughness: 0.84 })

      const torso = new THREE.Mesh(this.geoTorso, shirtMat)
      torso.position.y = 0.25
      torso.castShadow = true
      const collar = new THREE.Mesh(this.geoCollar, this.matAccessoryDark)
      collar.position.y = 0.45
      charGroup.add(torso, collar)

      const badgeMat = this.getBadgeMaterial(worker.badge, worker.shirtColor)
      const badge = new THREE.Mesh(this.geoBadgePlane, badgeMat)
      badge.position.set(0, 0.26, 0.128)
      charGroup.add(badge)

      const leftLeg = new THREE.Mesh(this.geoLeg, this.matPants)
      leftLeg.position.set(-0.095, -0.02, 0.1)
      leftLeg.rotation.x = -Math.PI * 0.38
      leftLeg.castShadow = true
      const rightLeg = new THREE.Mesh(this.geoLeg, this.matPants)
      rightLeg.position.set(0.095, -0.02, 0.1)
      rightLeg.rotation.x = -Math.PI * 0.38
      rightLeg.castShadow = true
      charGroup.add(leftLeg, rightLeg)

      const leftArmPivot = new THREE.Group()
      leftArmPivot.position.set(-0.285, 0.425, 0)
      const leftArm = new THREE.Mesh(this.geoArm, shirtMat)
      leftArm.position.y = -0.145
      leftArm.castShadow = true
      leftArmPivot.add(leftArm)
      leftArmPivot.rotation.x = -0.6

      const rightArmPivot = new THREE.Group()
      rightArmPivot.position.set(0.285, 0.425, 0)
      const rightArm = new THREE.Mesh(this.geoArm, shirtMat)
      rightArm.position.y = -0.145
      rightArm.castShadow = true
      rightArmPivot.add(rightArm)
      rightArmPivot.rotation.x = -0.6
      charGroup.add(leftArmPivot, rightArmPivot)

      const headGroup = new THREE.Group()
      headGroup.position.set(0, 0.68, 0)
      const headMesh = new THREE.Mesh(this.geoHead, skinMat)
      headMesh.castShadow = true
      const hairMesh = new THREE.Mesh(this.geoHair, hairMat)
      hairMesh.position.set(0, 0.16, -0.015)
      hairMesh.castShadow = true

      const leftEye = new THREE.Mesh(this.geoEye, this.matEye)
      leftEye.position.set(-0.082, 0.02, 0.184)
      const rightEye = new THREE.Mesh(this.geoEye, this.matEye)
      rightEye.position.set(0.082, 0.02, 0.184)
      const leftBlush = new THREE.Mesh(this.geoBlush, this.matBlush)
      leftBlush.position.set(-0.12, -0.04, 0.178)
      const rightBlush = new THREE.Mesh(this.geoBlush, this.matBlush)
      rightBlush.position.set(0.12, -0.04, 0.178)

      headGroup.add(headMesh, hairMesh, leftEye, rightEye, leftBlush, rightBlush)
      this.buildAccessory(headGroup, worker)
      charGroup.add(headGroup)
      root.add(charGroup)

      // Single delicate ultra-thin floating halo ring above 傻妞's crown
      if (isCommander) {
        const neuralHalo = new THREE.Mesh(
          new THREE.TorusGeometry(0.32, 0.014, 8, 36),
          this.matShaniuGold,
        )
        neuralHalo.position.set(charX, 1.96, 0.36)
        neuralHalo.rotation.x = Math.PI * 0.44
        root.add(neuralHalo)
        this.hubCommanderHalo = neuralHalo
      }

      // Clean Approval Beacon (single crystal + single ring, zero giant light cone)
      let diamondMesh: THREE.Mesh | null = null
      let diamondRing: THREE.Mesh | null = null
      if (worker.status === 'approval') {
        diamondMesh = new THREE.Mesh(this.geoDiamond, this.matDiamond)
        diamondMesh.position.set(charX, isCommander ? 2.26 : 1.78, 0.34)
        diamondRing = new THREE.Mesh(this.geoBeaconRing, this.matBeaconRing)
        diamondRing.position.copy(diamondMesh.position)
        root.add(diamondMesh, diamondRing)
      }

      // Under-desk floor status ring ONLY when active/error or commander
      let statusHalo: THREE.Mesh | null = null
      if (worker.status === 'working' || worker.status === 'error' || isCommander) {
        const haloColor =
          worker.status === 'error'
            ? 0xf43f5e
            : isCommander
              ? t.shaniuGold
              : 0x10b981
        const haloMat = new THREE.MeshBasicMaterial({
          color: haloColor,
          transparent: true,
          opacity: t.isLight ? 0.28 : 0.42,
          side: THREE.DoubleSide,
          depthWrite: false,
        })
        statusHalo = new THREE.Mesh(this.geoStatusHalo, haloMat)
        statusHalo.rotation.x = -Math.PI / 2
        statusHalo.position.set(isCommander ? 0 : 0.08, 0.012, 0.12)
        if (isCommander) statusHalo.scale.set(1.22, 1.22, 1)
        root.add(statusHalo)
      }

      // Hover & Selection floor rings
      const hoverRingMat = new THREE.MeshBasicMaterial({
        color: t.isLight ? 0x334155 : 0xe2e8f0,
        transparent: true,
        opacity: 0.38,
        side: THREE.DoubleSide,
        depthWrite: false,
      })
      const hoverRing = new THREE.Mesh(this.geoHoverRing, hoverRingMat)
      hoverRing.rotation.x = -Math.PI / 2
      hoverRing.position.set(isCommander ? 0 : 0.08, 0.015, 0.12)
      hoverRing.visible = false
      root.add(hoverRing)

      const selectColor =
        worker.status === 'approval' ? 0xf59e0b : worker.status === 'error' ? 0xf43f5e : 0x10b981
      const selectMat = new THREE.MeshBasicMaterial({
        color: selectColor,
        side: THREE.DoubleSide,
        transparent: true,
        opacity: 0.85,
      })
      const selectionRing = new THREE.Mesh(this.geoSelectRing, selectMat)
      selectionRing.rotation.x = -Math.PI / 2
      selectionRing.position.set(isCommander ? 0 : 0.08, 0.018, 0.12)
      selectionRing.visible = false
      root.add(selectionRing)

      // Invisible raycast hitbox
      const hitMesh = new THREE.Mesh(this.geoHit, this.matHit)
      hitMesh.position.set(0, 0.96, 0.08)
      hitMesh.userData.workerKey = worker.key
      root.add(hitMesh)

      this.workersGroup.add(root)
      this.workerRigs.push({
        worker,
        root,
        charGroup,
        headGroup,
        leftArmPivot,
        rightArmPivot,
        diamondMesh,
        diamondRing,
        statusHalo,
        hoverRing,
        selectionRing,
        hitMesh,
        anchorLocal: new THREE.Vector3(
          isCommander ? 0 : 0.2,
          isCommander ? (worker.status === 'approval' ? 2.6 : 2.34) : worker.status === 'approval' ? 2.18 : 1.74,
          0.25,
        ),
      })
    }
  }

  private buildLinks(links: WorldLink[], hubRoomIds: Set<string>) {
    const isNearHub = (pt: { x: number; z: number }) =>
      hubRoomIds.size > 0 && Math.hypot(pt.x, pt.z) < 3.6
    for (const link of links) {
      const startY = isNearHub(link.from) ? 1.65 : 1.28
      const endY = isNearHub(link.to) ? 1.65 : 1.42
      const start = new THREE.Vector3(link.from.x, startY, link.from.z)
      const end = new THREE.Vector3(link.to.x, endY, link.to.z)
      const mid = start.clone().add(end).multiplyScalar(0.5)
      const dist = start.distanceTo(end)
      mid.y += Math.min(4.6, 1.4 + dist * 0.2)

      const curve = new THREE.QuadraticBezierCurve3(start, mid, end)
      const tubeGeo = new THREE.TubeGeometry(curve, 32, 0.016, 8, false)
      const tubeMat = new THREE.MeshBasicMaterial({
        color: link.color,
        transparent: true,
        opacity: 0.42,
        depthWrite: false,
      })
      const tube = new THREE.Mesh(tubeGeo, tubeMat)
      this.linksGroup.add(tube)

      const pulseMat = new THREE.MeshBasicMaterial({ color: link.color })
      const pulse = new THREE.Mesh(this.geoLinkPulse, pulseMat)
      this.linksGroup.add(pulse)
      this.linkRigs.push({ link, curve, particles: [pulse] })
    }
  }

  private syncSelectionAndHoverRings() {
    for (const rig of this.workerRigs) {
      rig.selectionRing.visible = rig.worker.key === this.selectedKey
      rig.hoverRing.visible =
        rig.worker.key === this.hoveredKey && rig.worker.key !== this.selectedKey
    }
  }

  public setSelectedWorker(key: string | null) {
    this.selectedKey = key
    this.syncSelectionAndHoverRings()
  }

  public focusWorker(key: string) {
    const rig = this.workerRigs.find((item) => item.worker.key === key)
    if (!rig) return
    const target = new THREE.Vector3(rig.worker.x + 0.15, 1.0, rig.worker.z + 0.1)
    const pos = new THREE.Vector3(rig.worker.x + 1.85, 5.1, rig.worker.z + 6.4)
    this.startFly(pos, target, 550)
  }

  public focusRoom(roomId: string) {
    const room = this.lastSnapshot?.rooms.find((r) => r.id === roomId)
    if (!room) return
    if (room.isHub || room.id === 'hub-core') {
      this.focusHub()
      return
    }
    const span = Math.max(room.width, room.depth)
    const dist = THREE.MathUtils.clamp(span * 1.45, 7.2, 16)
    const target = new THREE.Vector3(room.x, 1.0, room.z)
    const pos = new THREE.Vector3(room.x + dist * 0.2, Math.max(5.6, dist * 0.62), room.z + dist * 0.85)
    this.startFly(pos, target, 620)
  }

  public focusHub() {
    const hubWorker =
      this.workerRigs.find((r) => r.worker.isHubCommander) ??
      this.workerRigs.find((r) => r.worker.agentId === 'intelligence-hub')
    const tx = hubWorker?.worker.x ?? 0
    const tz = hubWorker?.worker.z ?? 0
    this.startFly(
      new THREE.Vector3(tx + 2.4, 5.3, tz + 7.4),
      new THREE.Vector3(tx, 1.35, tz),
      620,
    )
  }

  public resetOverview() {
    const bounds = this.lastBounds ?? (this.lastSnapshot ? computeWorldBounds(this.lastSnapshot) : null)
    if (bounds) {
      const { pos, target } = this.computeOverviewFraming(bounds)
      this.startFly(pos, target, 620)
    } else {
      this.startFly(FALLBACK_OVERVIEW_POS.clone(), FALLBACK_OVERVIEW_TARGET.clone(), 620)
    }
  }

  public zoomBy(factor: number) {
    this.lastUserInteractionAt = performance.now()
    this.flyAnim = null
    const offset = this.camera.position.clone().sub(this.controls.target)
    const len = offset.length()
    const nextLen = THREE.MathUtils.clamp(
      len * factor,
      this.controls.minDistance,
      this.controls.maxDistance,
    )
    offset.setLength(nextLen)
    this.camera.position.copy(this.controls.target).add(offset)
    this.controls.update()
  }

  public setAutoCruise(enabled: boolean) {
    this.autoCruise = enabled
    this.controls.autoRotate = enabled
    this.controls.autoRotateSpeed = 0.6
    this.lastUserInteractionAt = performance.now()
    this.scheduleFrame()
  }

  public setActive(active: boolean) {
    this.active = active
    if (active) {
      this.lastFrameTs = performance.now()
      this.scheduleFrame()
    } else if (this.rafId) {
      cancelAnimationFrame(this.rafId)
      this.rafId = 0
    }
  }

  private startFly(endPos: THREE.Vector3, endTarget: THREE.Vector3, durationMs: number) {
    this.flyAnim = {
      startPos: this.camera.position.clone(),
      startTarget: this.controls.target.clone(),
      endPos,
      endTarget,
      startedAt: performance.now(),
      durationMs,
    }
    this.lastUserInteractionAt = performance.now()
    this.scheduleFrame()
  }

  private handleResize() {
    if (this.disposed) return
    const width = Math.max(1, this.container.clientWidth)
    const height = Math.max(1, this.container.clientHeight)
    const dpr = Math.min(window.devicePixelRatio || 1, 2.5)
    this.camera.aspect = width / height
    this.camera.updateProjectionMatrix()
    this.renderer.setPixelRatio(dpr)
    this.renderer.setSize(width, height, false)
    this.projectWorkers()
  }

  private onPointerDown = (event: PointerEvent) => {
    this.lastUserInteractionAt = performance.now()
    this.pointerDownPos = { x: event.clientX, y: event.clientY }
    if (event.button === 0 && event.shiftKey) {
      this.controls.mouseButtons.LEFT = THREE.MOUSE.ROTATE
    } else if (event.button === 0) {
      this.controls.mouseButtons.LEFT = THREE.MOUSE.PAN
    }
  }

  private onPointerMove = (event: PointerEvent) => {
    this.updatePointerNdc(event)
    const hitKey = this.pickWorkerKey()
    if (hitKey !== this.hoveredKey) {
      this.hoveredKey = hitKey
      this.renderer.domElement.style.cursor = hitKey ? 'pointer' : 'grab'
      this.syncSelectionAndHoverRings()
      this.callbacks.onHoverWorker?.(hitKey)
    }
  }

  private onPointerUp = (event: PointerEvent) => {
    this.controls.mouseButtons.LEFT = THREE.MOUSE.PAN
    if (event.button !== 0 || !this.pointerDownPos) return
    const dx = event.clientX - this.pointerDownPos.x
    const dy = event.clientY - this.pointerDownPos.y
    this.pointerDownPos = null
    if (Math.hypot(dx, dy) > 6) return

    this.updatePointerNdc(event)
    const hitKey = this.pickWorkerKey()
    if (hitKey) {
      this.setSelectedWorker(hitKey)
      this.focusWorker(hitKey)
      this.callbacks.onSelectWorker?.(hitKey)
    } else {
      this.setSelectedWorker(null)
      this.callbacks.onSelectWorker?.(null)
    }
  }

  private onDoubleClick = (event: MouseEvent) => {
    this.updatePointerNdc(event)
    const hitKey = this.pickWorkerKey()
    if (!hitKey) {
      this.resetOverview()
    }
  }

  private onKeyDown = (event: KeyboardEvent) => {
    if (isEditableFocused()) return
    const key = event.key.toLowerCase()
    if (key === 'w' || key === 'a' || key === 's' || key === 'd' || key === 'q' || key === 'e') {
      this.keysPressed.add(key)
      this.lastUserInteractionAt = performance.now()
      this.flyAnim = null
    }
  }

  private onKeyUp = (event: KeyboardEvent) => {
    this.keysPressed.delete(event.key.toLowerCase())
  }

  private onVisibilityChange = () => {
    if (!document.hidden && this.active) {
      this.lastFrameTs = performance.now()
      this.scheduleFrame()
    }
  }

  private bindEvents() {
    const dom = this.renderer.domElement
    dom.addEventListener('pointerdown', this.onPointerDown)
    dom.addEventListener('pointermove', this.onPointerMove)
    dom.addEventListener('pointerup', this.onPointerUp)
    dom.addEventListener('dblclick', this.onDoubleClick)
    window.addEventListener('keydown', this.onKeyDown)
    window.addEventListener('keyup', this.onKeyUp)
    document.addEventListener('visibilitychange', this.onVisibilityChange)
  }

  private updatePointerNdc(event: { clientX: number; clientY: number }) {
    const rect = this.renderer.domElement.getBoundingClientRect()
    if (rect.width <= 0 || rect.height <= 0) return
    this.pointerNdc.x = ((event.clientX - rect.left) / rect.width) * 2 - 1
    this.pointerNdc.y = -((event.clientY - rect.top) / rect.height) * 2 + 1
  }

  private pickWorkerKey(): string | null {
    if (this.workerRigs.length === 0) return null
    this.raycaster.setFromCamera(this.pointerNdc, this.camera)
    const hits = this.raycaster.intersectObjects(
      this.workerRigs.map((rig) => rig.hitMesh),
      false,
    )
    if (hits.length === 0) return null
    const key = hits[0].object.userData.workerKey
    return typeof key === 'string' ? key : null
  }

  private applyKeyboardNavigation(dt: number) {
    if (this.keysPressed.size === 0 || isEditableFocused()) return
    const moveSpeed = 12 * dt
    const up = new THREE.Vector3(0, 1, 0)
    const forward = new THREE.Vector3()
    this.camera.getWorldDirection(forward)
    forward.y = 0
    if (forward.lengthSq() > 1e-6) forward.normalize()
    const right = new THREE.Vector3().crossVectors(forward, up).normalize()

    const delta = new THREE.Vector3()
    if (this.keysPressed.has('w')) delta.addScaledVector(forward, moveSpeed)
    if (this.keysPressed.has('s')) delta.addScaledVector(forward, -moveSpeed)
    if (this.keysPressed.has('d')) delta.addScaledVector(right, moveSpeed)
    if (this.keysPressed.has('a')) delta.addScaledVector(right, -moveSpeed)
    if (delta.lengthSq() > 0) {
      this.camera.position.add(delta)
      this.controls.target.add(delta)
    }

    const yawStep = 1.45 * dt
    if (this.keysPressed.has('q') || this.keysPressed.has('e')) {
      const angle = this.keysPressed.has('q') ? yawStep : -yawStep
      const offset = this.camera.position.clone().sub(this.controls.target)
      offset.applyAxisAngle(up, angle)
      this.camera.position.copy(this.controls.target).add(offset)
    }
  }

  private projectWorkers() {
    const width = this.container.clientWidth
    const height = this.container.clientHeight
    if (width <= 0 || height <= 0) return

    if (this.callbacks.onProject) {
      const out: ProjectedWorkerOverlay[] = []
      for (const rig of this.workerRigs) {
        this.projVec.copy(rig.anchorLocal).applyMatrix4(rig.root.matrixWorld)
        const distance = this.camera.position.distanceTo(this.projVec)
        this.projVec.project(this.camera)
        const visible =
          this.projVec.z >= -1 &&
          this.projVec.z <= 1 &&
          this.projVec.x >= -1.12 &&
          this.projVec.x <= 1.12 &&
          this.projVec.y >= -1.12 &&
          this.projVec.y <= 1.12
        const sx = (this.projVec.x * 0.5 + 0.5) * width
        const sy = (-this.projVec.y * 0.5 + 0.5) * height
        out.push({
          key: rig.worker.key,
          x: sx,
          y: sy,
          visible,
          distance,
        })
      }
      this.callbacks.onProject(out)
    }

    if (this.callbacks.onProjectRooms) {
      const roomsOut: ProjectedRoomOverlay[] = []
      for (const anchor of this.roomAnchors) {
        this.projVec.copy(anchor.pos)
        this.projVec.project(this.camera)
        const visible =
          this.projVec.z >= -1 &&
          this.projVec.z <= 1 &&
          this.projVec.x >= -1.08 &&
          this.projVec.x <= 1.08 &&
          this.projVec.y >= -1.08 &&
          this.projVec.y <= 1.08
        roomsOut.push({
          id: anchor.id,
          x: (this.projVec.x * 0.5 + 0.5) * width,
          y: (-this.projVec.y * 0.5 + 0.5) * height,
          visible,
        })
      }
      this.callbacks.onProjectRooms(roomsOut)
    }
  }

  private renderNow() {
    this.scene.updateMatrixWorld()
    this.renderer.render(this.scene, this.camera)
    this.projectWorkers()
  }

  private scheduleFrame() {
    if (this.disposed || !this.active || document.hidden || this.rafId !== 0) return
    this.rafId = requestAnimationFrame(this.tick)
  }

  private tick = (now: number) => {
    this.rafId = 0
    if (this.disposed || !this.active || document.hidden) return

    const hasWorking = this.workerRigs.some((r) => r.worker.status === 'working')
    const hasApproval = this.workerRigs.some((r) => r.worker.status === 'approval')
    const activeMotion =
      this.flyAnim !== null ||
      this.autoCruise ||
      this.keysPressed.size > 0 ||
      hasWorking ||
      hasApproval ||
      this.linkRigs.length > 0 ||
      now - this.lastUserInteractionAt < 1200

    const minIntervalMs = activeMotion ? 15 : 32
    if (this.lastRenderTs > 0 && now - this.lastRenderTs < minIntervalMs) {
      this.scheduleFrame()
      return
    }
    const dt = Math.min(0.1, this.lastFrameTs > 0 ? (now - this.lastFrameTs) / 1000 : 0.016)
    this.lastFrameTs = now
    this.lastRenderTs = now
    this.simTime += dt

    if (this.flyAnim) {
      const u = Math.min(1, (now - this.flyAnim.startedAt) / this.flyAnim.durationMs)
      const eased = easeInOutCubic(u)
      this.camera.position.lerpVectors(this.flyAnim.startPos, this.flyAnim.endPos, eased)
      this.controls.target.lerpVectors(this.flyAnim.startTarget, this.flyAnim.endTarget, eased)
      if (u >= 1) this.flyAnim = null
    }

    this.applyKeyboardNavigation(dt)
    this.controls.update()

    if (hasWorking && now - this.lastWorkingScreenDraw > 250) {
      this.lastWorkingScreenDraw = now
      this.redrawWorkingScreen(this.simTime)
    }

    if (this.hubCommanderHalo) {
      this.hubCommanderHalo.rotation.z = -this.simTime * 0.45
      this.hubCommanderHalo.position.y = 1.96 + Math.sin(this.simTime * 2.0) * 0.03
    }

    // Animate workers cleanly
    for (let idx = 0; idx < this.workerRigs.length; idx += 1) {
      const rig = this.workerRigs[idx]
      const phase = this.simTime + idx * 1.17
      if (rig.worker.status === 'working') {
        rig.leftArmPivot.rotation.x = -0.74 + Math.sin(phase * 12) * 0.2
        rig.rightArmPivot.rotation.x = -0.74 + Math.cos(phase * 12) * 0.2
        rig.headGroup.rotation.x = Math.sin(phase * 2.2) * 0.05
        rig.headGroup.rotation.y = Math.sin(phase * 1.3) * 0.09
        rig.charGroup.position.y = 0.47 + Math.sin(phase * 6) * 0.007
      } else if (rig.worker.status === 'approval') {
        rig.leftArmPivot.rotation.x = -0.44
        rig.rightArmPivot.rotation.x = -1.05 + Math.sin(phase * 2.2) * 0.07
        rig.headGroup.rotation.x = -0.16 + Math.sin(phase * 2.0) * 0.04
        rig.headGroup.rotation.y = Math.sin(phase * 1.0) * 0.07
        if (rig.diamondMesh) {
          const baseY = rig.worker.isHubCommander ? 2.26 : 1.78
          const yBob = baseY + Math.sin(phase * 3.0) * 0.08
          rig.diamondMesh.rotation.y = phase * 1.9
          rig.diamondMesh.position.y = yBob
          if (rig.diamondRing) {
            rig.diamondRing.position.y = yBob
            rig.diamondRing.rotation.x = phase * 1.4
            rig.diamondRing.rotation.y = phase * 0.9
          }
        }
      } else if (rig.worker.status === 'error') {
        rig.leftArmPivot.rotation.x = -0.55
        rig.rightArmPivot.rotation.x = -0.55
        rig.headGroup.rotation.z = Math.sin(phase * 4.2) * 0.04
        if (rig.statusHalo) {
          const errPulse = 1 + Math.sin(phase * 4.5) * 0.06
          rig.statusHalo.scale.set(errPulse, errPulse, 1)
        }
      } else {
        rig.leftArmPivot.rotation.x = -0.52 + Math.sin(phase * 1.2) * 0.025
        rig.rightArmPivot.rotation.x = -0.52 - Math.sin(phase * 1.2) * 0.025
        rig.headGroup.rotation.x = Math.sin(phase * 1.0) * 0.03
        rig.headGroup.rotation.y = Math.sin(phase * 0.4) * 0.1
        rig.charGroup.position.y = 0.47 + Math.sin(phase * 1.5) * 0.006
      }

      if (rig.selectionRing.visible) {
        const pulse = 1 + Math.sin(this.simTime * 4) * 0.045
        rig.selectionRing.scale.set(pulse, pulse, 1)
      }
    }

    // Restrained single-sphere pulses along active energy arcs
    for (let i = 0; i < this.linkRigs.length; i += 1) {
      const rig = this.linkRigs[i]
      const speed = rig.link.kind === 'approval' ? 0.34 : 0.46
      for (let pIdx = 0; pIdx < rig.particles.length; pIdx += 1) {
        const t = (this.simTime * speed + i * 0.19) % 1
        rig.curve.getPointAt(t, rig.particles[pIdx].position)
      }
    }

    this.renderNow()
    this.scheduleFrame()
  }

  public dispose() {
    if (this.disposed) return
    this.disposed = true
    if (this.rafId) {
      cancelAnimationFrame(this.rafId)
      this.rafId = 0
    }
    this.resizeObserver.disconnect()
    const dom = this.renderer.domElement
    dom.removeEventListener('pointerdown', this.onPointerDown)
    dom.removeEventListener('pointermove', this.onPointerMove)
    dom.removeEventListener('pointerup', this.onPointerUp)
    dom.removeEventListener('dblclick', this.onDoubleClick)
    window.removeEventListener('keydown', this.onKeyDown)
    window.removeEventListener('keyup', this.onKeyUp)
    document.removeEventListener('visibilitychange', this.onVisibilityChange)

    this.clearSceneGroups()

    for (const tex of this.badgeTextures.values()) tex.dispose()
    for (const mat of this.badgeMaterials.values()) mat.dispose()
    for (const mat of this.screenMaterials.values()) {
      mat.map?.dispose()
      mat.dispose()
    }
    for (const geo of this.getSharedGeometries()) geo.dispose()
    for (const mat of this.getSharedMaterials()) mat.dispose()
    for (const res of this.disposableResources) res.dispose()

    this.workingScreenTex?.dispose()
    this.commanderWingTex?.dispose()
    this.skyTex?.dispose()
    this.floorTex?.dispose()
    this.envTarget?.dispose()

    this.skyMesh.geometry.dispose()
    if (!Array.isArray(this.skyMesh.material)) this.skyMesh.material.dispose()
    this.floorMesh.geometry.dispose()
    if (!Array.isArray(this.floorMesh.material)) this.floorMesh.material.dispose()

    this.controls.dispose()
    this.renderer.dispose()
    if (dom.parentElement === this.container) {
      this.container.removeChild(dom)
    }
  }
}
