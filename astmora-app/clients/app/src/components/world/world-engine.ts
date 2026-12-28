import * as THREE from 'three'
import {
  buildInterior,
  interiorBounds,
  paintWallScreen,
  wallScreenDigest,
  wallScreenPose,
} from './world-interior.ts'
import {
  attachRoleDeskProps,
  buildBossAvatar,
  buildRoboCat,
  buildShaniuIpHead,
  buildSocialAlcoves,
  createContactShadowPlane,
  createContactShadowTexture,
  createFloorRippleRig,
  createSparkleBurstRig,
  createWeatherSystem,
  type BossAvatarRig,
  type FloorRippleRig,
  type RoboCatRig,
  type SocialAlcoveHandles,
  type SparkleBurstRig,
  type WeatherSystemHandle,
} from './world-props.ts'
import {
  WorldBehaviorController,
  type BossNearbyTarget,
} from './world-behavior.ts'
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
  roaming?: boolean
  moodEmoji?: string
  moodLabel?: string
}

export type ProjectedRoomOverlay = {
  id: string
  x: number
  y: number
  visible: boolean
}

export type SavedWorldCameraState = {
  pos: [number, number, number]
  target: [number, number, number]
  overviewActive: boolean
  mode: 'live' | 'demo' | null
}

export type WorldEngineCallbacks = {
  onSelectWorker?: (key: string | null) => void
  onHoverWorker?: (key: string | null) => void
  onProject?: (items: ProjectedWorkerOverlay[]) => void
  onProjectRooms?: (items: ProjectedRoomOverlay[]) => void
  onPetInteract?: (kind: string, message: string) => void
  onDirectorChange?: (enabled: boolean) => void
  onSelectRack?: (rack: WorldRack) => void
  onSelectBonsai?: () => void
  onSelectWallScreen?: () => void
  onBellRing?: (huddleActive: boolean, gatheredCount: number) => void
  onBossNearbyChange?: (target: BossNearbyTarget | null) => void
}

type WorkerRig = {
  worker: WorldWorker
  root: THREE.Group
  avatarRoot: THREE.Group
  charGroup: THREE.Group
  headGroup: THREE.Group
  leftEye: THREE.Mesh
  rightEye: THREE.Mesh
  leftArmPivot: THREE.Group
  rightArmPivot: THREE.Group
  leftForearmPivot: THREE.Group
  rightForearmPivot: THREE.Group
  leftHipPivot: THREE.Group
  rightHipPivot: THREE.Group
  leftKneePivot: THREE.Group
  rightKneePivot: THREE.Group
  coffeeMugInHand: THREE.Mesh
  walkShadow: THREE.Mesh
  homeAvatarPos: THREE.Vector3
  homeAvatarYaw: number
  diamondMesh: THREE.Mesh | null
  diamondRing: THREE.Mesh | null
  statusHalo: THREE.Mesh | null
  hoverRing: THREE.Mesh
  selectionRing: THREE.Mesh
  hitMesh: THREE.Mesh
  avatarHitMesh: THREE.Mesh
  anchorLocal: THREE.Vector3
  avatarAnchorY: number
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
  private deskWoodTex: THREE.CanvasTexture | null = null
  private rugWeaveTex: THREE.CanvasTexture | null = null

  // Scene hierarchy groups
  private readonly interior = new THREE.Group()
  private interiorKey = ''
  private geometryKey = ''
  private readonly promenadeGroup = new THREE.Group()
  private readonly roomsGroup = new THREE.Group()
  private readonly workersGroup = new THREE.Group()
  private readonly racksGroup = new THREE.Group()
  private readonly linksGroup = new THREE.Group()
  private readonly socialGroup = new THREE.Group()
  private readonly petGroup = new THREE.Group()
  private readonly weatherGroup = new THREE.Group()
  private readonly bossGroup = new THREE.Group()
  private readonly contactShadowTex: THREE.CanvasTexture
  private readonly behavior = new WorldBehaviorController()
  private readonly sparkleRig: SparkleBurstRig
  private readonly floorRippleRig: FloorRippleRig
  private socialHandles: SocialAlcoveHandles | null = null
  private roboCatRig: RoboCatRig | null = null
  private bossAvatarRig: BossAvatarRig | null = null
  private weatherHandle: WeatherSystemHandle | null = null
  private animatedDeskProps: THREE.Object3D[] = []
  private rackHitMeshes: THREE.Mesh[] = []
  private bellHitMeshes: THREE.Object3D[] = []
  private dropTargetKey: string | null = null
  private lastBossNearbySig = ''
  private prevWorkerStatuses = new Map<string, WorldWorkerStatus>()
  private petClickCount = 0

  // Reusable sculpted architectural & character geometries
  private readonly geoDeskTop = new RoundedBoxGeometry(1.62, 0.048, 0.8, 3, 0.016)
  private readonly geoDeskMat = new RoundedBoxGeometry(1.04, 0.007, 0.44, 2, 0.003)
  private readonly geoDeskLegPost = new RoundedBoxGeometry(0.032, 0.705, 0.032, 2, 0.008)
  private readonly geoDeskLegRunner = new RoundedBoxGeometry(0.034, 0.026, 0.68, 2, 0.008)
  private readonly geoDeskModesty = new RoundedBoxGeometry(1.42, 0.065, 0.024, 2, 0.006)
  private readonly geoMonitorFrame = new RoundedBoxGeometry(0.96, 0.45, 0.032, 2, 0.012)
  private readonly geoMonitorScreen = new THREE.PlaneGeometry(0.91, 0.4)
  private readonly geoMonitorStand = new RoundedBoxGeometry(0.052, 0.25, 0.032, 2, 0.008)
  private readonly geoMonitorBase = new RoundedBoxGeometry(0.28, 0.016, 0.18, 2, 0.006)
  private readonly geoMonitorBias = new RoundedBoxGeometry(0.68, 0.026, 0.014, 2, 0.006)
  private readonly geoKeyboard = new RoundedBoxGeometry(0.42, 0.014, 0.145, 2, 0.005)
  private readonly geoMouse = new RoundedBoxGeometry(0.068, 0.018, 0.105, 2, 0.009)
  private readonly geoNotebook = new RoundedBoxGeometry(0.22, 0.014, 0.16, 2, 0.004)
  private readonly geoMug = new THREE.CylinderGeometry(0.044, 0.039, 0.1, 14)
  private readonly geoLampBase = new THREE.CylinderGeometry(0.068, 0.08, 0.018, 14)
  private readonly geoLampPole = new THREE.CylinderGeometry(0.011, 0.012, 0.34, 8)
  private readonly geoLampArm = new THREE.CylinderGeometry(0.009, 0.009, 0.22, 8)
  private readonly geoLampShade = new THREE.ConeGeometry(0.072, 0.092, 16)
  private readonly geoLampBulb = new THREE.SphereGeometry(0.032, 10, 8)

  private readonly geoChairSeat = new RoundedBoxGeometry(0.46, 0.056, 0.44, 3, 0.022)
  private readonly geoChairBack = new RoundedBoxGeometry(0.42, 0.39, 0.046, 3, 0.02)
  private readonly geoChairSpine = new RoundedBoxGeometry(0.05, 0.28, 0.032, 2, 0.01)
  private readonly geoChairArm = new RoundedBoxGeometry(0.042, 0.026, 0.24, 2, 0.01)
  private readonly geoChairArmPost = new THREE.CylinderGeometry(0.014, 0.016, 0.17, 8)
  private readonly geoChairStem = new THREE.CylinderGeometry(0.028, 0.034, 0.38, 10)
  private readonly geoChairSpoke = new THREE.BoxGeometry(0.028, 0.022, 0.24)
  private readonly geoChairCaster = new THREE.CylinderGeometry(0.022, 0.022, 0.024, 8)

  // Sculpted architectural human-proportioned character geometries
  private readonly geoHead = new THREE.SphereGeometry(0.132, 16, 14)
  private readonly geoNeck = new THREE.CylinderGeometry(0.044, 0.05, 0.085, 10)
  private readonly geoHairDome = new THREE.SphereGeometry(0.14, 16, 12, 0, Math.PI * 2, 0, Math.PI * 0.64)
  private readonly geoHairBack = new THREE.SphereGeometry(0.132, 14, 10)
  private readonly geoEye = new THREE.SphereGeometry(0.015, 8, 6)
  private readonly geoTorso = new RoundedBoxGeometry(0.35, 0.4, 0.19, 3, 0.072)
  private readonly geoShoulders = new THREE.CapsuleGeometry(0.072, 0.28, 6, 12)
  private readonly geoCollar = new THREE.CylinderGeometry(0.076, 0.095, 0.045, 12)
  private readonly geoUpperArm = new THREE.CapsuleGeometry(0.044, 0.15, 6, 10)
  private readonly geoForearm = new THREE.CapsuleGeometry(0.036, 0.155, 6, 10)
  private readonly geoHand = new THREE.SphereGeometry(0.035, 8, 8)
  private readonly geoThigh = new THREE.CapsuleGeometry(0.058, 0.22, 6, 10)
  private readonly geoCalf = new THREE.CapsuleGeometry(0.044, 0.27, 6, 10)
  private readonly geoShoe = new RoundedBoxGeometry(0.082, 0.052, 0.165, 2, 0.02)

  // Refined character accessories scaled to sculpted head
  private readonly geoHeadband = new THREE.TorusGeometry(0.145, 0.014, 8, 22, Math.PI)
  private readonly geoEarCup = new THREE.CylinderGeometry(0.046, 0.046, 0.036, 12)
  private readonly geoGlassLens = new RoundedBoxGeometry(0.058, 0.036, 0.01, 2, 0.005)
  private readonly geoGlassBridge = new THREE.BoxGeometry(0.032, 0.008, 0.01)
  private readonly geoVisor = new THREE.CylinderGeometry(0.144, 0.144, 0.05, 18, 1, true, -0.75, 1.5)
  private readonly geoCrownRing = new THREE.TorusGeometry(0.105, 0.012, 8, 24)
  private readonly geoCrownPeak = new THREE.ConeGeometry(0.024, 0.055, 6)
  private readonly geoCapCrown = new THREE.SphereGeometry(0.142, 16, 10, 0, Math.PI * 2, 0, Math.PI * 0.52)
  private readonly geoCapBrim = new RoundedBoxGeometry(0.19, 0.014, 0.11, 2, 0.006)

  // Minimalist status & link geometries
  private readonly geoDiamond = new THREE.OctahedronGeometry(0.14, 0)
  private readonly geoBeaconRing = new THREE.TorusGeometry(0.23, 0.011, 8, 28)
  private readonly geoStatusHalo = new THREE.RingGeometry(0.56, 0.64, 32)
  private readonly geoHoverRing = new THREE.RingGeometry(0.65, 0.71, 32)
  private readonly geoSelectRing = new THREE.RingGeometry(0.72, 0.84, 36)
  private readonly geoHit = new THREE.BoxGeometry(1.75, 2.2, 1.55)
  private readonly geoLinkPulse = new THREE.SphereGeometry(0.042, 10, 10)
  private readonly geoMonolith = new RoundedBoxGeometry(0.92, 2.04, 0.76, 3, 0.036)
  private readonly geoMonolithCap = new RoundedBoxGeometry(0.96, 0.05, 0.8, 2, 0.018)
  private readonly geoMonolithLed = new THREE.SphereGeometry(0.03, 10, 8)

  // Quiet organic plant geometries
  private readonly geoPot = new THREE.CylinderGeometry(0.16, 0.13, 0.3, 14)
  private readonly geoSoil = new THREE.CylinderGeometry(0.145, 0.145, 0.025, 12)
  private readonly geoStem = new THREE.CylinderGeometry(0.018, 0.024, 0.32, 8)
  private readonly geoLeafBig = new THREE.SphereGeometry(0.18, 12, 10)
  private readonly geoLeafMed = new THREE.SphereGeometry(0.13, 10, 8)

  // Theme-driven shared materials
  private readonly matDesk = new THREE.MeshStandardMaterial({ roughness: 0.46, metalness: 0.06 })
  private readonly matDeskMat = new THREE.MeshStandardMaterial({ roughness: 0.88, metalness: 0.04 })
  private readonly matLeg = new THREE.MeshStandardMaterial({ roughness: 0.34, metalness: 0.62 })
  private readonly matFrame = new THREE.MeshStandardMaterial({ roughness: 0.36, metalness: 0.48 })
  private readonly matPeriph = new THREE.MeshStandardMaterial({ color: 0x3b4452, roughness: 0.42, metalness: 0.34 })
  private readonly matNotebook = new THREE.MeshStandardMaterial({ color: 0xd8cfc2, roughness: 0.84, metalness: 0.02 })
  private readonly matMug = new THREE.MeshStandardMaterial({ roughness: 0.32, metalness: 0.05 })
  private readonly matChairFabric = new THREE.MeshStandardMaterial({ roughness: 0.82, metalness: 0.04 })
  private readonly matChairFrame = new THREE.MeshStandardMaterial({ roughness: 0.3, metalness: 0.72 })
  private readonly matEye = new THREE.MeshStandardMaterial({ color: 0x111827, roughness: 0.22, metalness: 0.08 })
  private readonly matPants = new THREE.MeshStandardMaterial({ color: 0x2a323e, roughness: 0.84 })
  private readonly matShoe = new THREE.MeshStandardMaterial({ color: 0x1c2129, roughness: 0.52, metalness: 0.1 })
  private readonly matRug = new THREE.MeshStandardMaterial({ roughness: 0.92, metalness: 0.02 })
  private readonly matPot = new THREE.MeshStandardMaterial({ roughness: 0.72 })
  private readonly matSoil = new THREE.MeshStandardMaterial({ color: 0x3d2f24, roughness: 0.96 })
  private readonly matStem = new THREE.MeshStandardMaterial({ color: 0x564638, roughness: 0.9 })
  private readonly matLeaf = new THREE.MeshStandardMaterial({ roughness: 0.72 })
  private readonly matLeafAlt = new THREE.MeshStandardMaterial({ roughness: 0.7 })
  private readonly matLampMetal = new THREE.MeshStandardMaterial({ roughness: 0.28, metalness: 0.76 })
  private readonly matLampBulb = new THREE.MeshStandardMaterial({ roughness: 0.2 })
  private readonly matAccessoryDark = new THREE.MeshStandardMaterial({ color: 0x1c2430, roughness: 0.36, metalness: 0.45 })
  private readonly matShaniuGold = new THREE.MeshStandardMaterial({
    color: 0xc29446,
    emissive: 0xa6792c,
    emissiveIntensity: 0.2,
    roughness: 0.26,
    metalness: 0.78,
  })
  private readonly matDiamond = new THREE.MeshStandardMaterial({
    color: 0xf59e0b,
    emissive: 0xd97706,
    emissiveIntensity: 0.75,
    roughness: 0.22,
    metalness: 0.38,
  })
  private readonly matBeaconRing = new THREE.MeshStandardMaterial({
    color: 0xf59e0b,
    emissive: 0xd97706,
    emissiveIntensity: 0.48,
    roughness: 0.28,
  })
  private readonly matHit = new THREE.MeshBasicMaterial({ visible: false })
  private readonly matRack = new THREE.MeshStandardMaterial({ roughness: 0.48, metalness: 0.36 })
  private readonly matRackTrim = new THREE.MeshStandardMaterial({ roughness: 0.38, metalness: 0.52 })
  private readonly screenMaterials = new Map<WorldWorkerStatus, THREE.MeshBasicMaterial>()
  private readonly workingScreenCanvas: HTMLCanvasElement
  private readonly workingScreenCtx: CanvasRenderingContext2D | null
  private workingScreenTex: THREE.CanvasTexture | null = null
  private lastWorkingScreenDraw = 0

  // Live architectural wall-mounted Mission Control Big Screen
  private readonly wallScreenCanvas: HTMLCanvasElement
  private readonly wallScreenCtx: CanvasRenderingContext2D | null
  private readonly wallScreenTex: THREE.CanvasTexture
  private readonly wallScreenMesh: THREE.Mesh
  private wallScreenKey = ''
  private wallScreenHovered = false

  // Subtle side-screen telemetry for Shaniu's curved desk
  private commanderWingTex: THREE.CanvasTexture | null = null
  private hubCommanderHalo: THREE.Mesh | null = null
  private readonly disposableResources: Array<{ dispose: () => void }> = []

  private workerRigs: WorkerRig[] = []
  private linkRigs: LinkRig[] = []
  private roomAnchors: Array<{ id: string; pos: THREE.Vector3 }> = []
  private lastSnapshot: WorldSnapshot | null = null
  private lastBounds: WorldBounds | null = null
  private overviewActive = true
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
    this.renderer.shadowMap.type = THREE.PCFShadowMap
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
      this.overviewActive = false
      this.lastUserInteractionAt = performance.now()
      this.flyAnim = null
      if (this.autoCruise) {
        this.autoCruise = false
        this.controls.autoRotate = false
        this.callbacks.onDirectorChange?.(false)
      }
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
    this.floorMesh.position.y = -0.35
    this.floorMesh.receiveShadow = true
    this.scene.add(this.floorMesh)

    this.contactShadowTex = createContactShadowTexture()
    this.sparkleRig = createSparkleBurstRig()
    this.floorRippleRig = createFloorRippleRig()

    this.scene.add(
      this.interior,
      this.promenadeGroup,
      this.roomsGroup,
      this.racksGroup,
      this.socialGroup,
      this.workersGroup,
      this.petGroup,
      this.bossGroup,
      this.linksGroup,
      this.weatherGroup,
      this.sparkleRig.group,
      this.floorRippleRig.group,
    )

    this.workingScreenCanvas = document.createElement('canvas')
    this.workingScreenCanvas.width = 320
    this.workingScreenCanvas.height = 160
    this.workingScreenCtx = this.workingScreenCanvas.getContext('2d')

    this.wallScreenCanvas = document.createElement('canvas')
    this.wallScreenCanvas.width = 1536
    this.wallScreenCanvas.height = 656
    this.wallScreenCtx = this.wallScreenCanvas.getContext('2d')
    this.wallScreenTex = this.applyCrispTexture(new THREE.CanvasTexture(this.wallScreenCanvas))
    this.wallScreenMesh = new THREE.Mesh(
      new THREE.PlaneGeometry(4.66, 1.98),
      new THREE.MeshBasicMaterial({ map: this.wallScreenTex, toneMapped: false }),
    )
    this.wallScreenMesh.visible = false
    this.scene.add(this.wallScreenMesh)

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
    if (this.lastBounds) {
      this.fitShadowCamera(this.lastBounds)
    }
    if (this.lastSnapshot) {
      this.renderSnapshotScene(this.lastSnapshot)
      this.refreshWallScreen(this.lastSnapshot, true)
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
  private createDeskWoodTexture(theme: WorldThemeSpec): THREE.CanvasTexture {
    const canvas = document.createElement('canvas')
    canvas.width = 512
    canvas.height = 256
    const ctx = canvas.getContext('2d')
    if (ctx) {
      ctx.fillStyle = theme.deskTop
      ctx.fillRect(0, 0, 512, 256)
      for (let y = 0; y < 256; y += 3) {
        const alpha = ((y * 37) % 13) * 0.007
        ctx.fillStyle = y % 6 === 0 ? `rgba(255,240,215,${alpha})` : `rgba(38,20,10,${alpha + 0.03})`
        ctx.fillRect(0, y, 512, 2)
      }
      for (let i = 0; i < 60; i++) {
        const sx = (i * 73) % 512
        const sy = (i * 41) % 256
        ctx.fillStyle = i % 2 === 0 ? 'rgba(255,240,210,0.06)' : 'rgba(32,16,8,0.08)'
        ctx.fillRect(sx, sy, 85 + (i % 5) * 28, 1.5)
      }
    }
    const tex = new THREE.CanvasTexture(canvas)
    tex.wrapS = THREE.RepeatWrapping
    tex.wrapT = THREE.RepeatWrapping
    return this.applyCrispTexture(tex)
  }

  private createRugWeaveTexture(theme: WorldThemeSpec): THREE.CanvasTexture {
    const size = 256
    const canvas = document.createElement('canvas')
    canvas.width = size
    canvas.height = size
    const ctx = canvas.getContext('2d')
    if (ctx) {
      ctx.fillStyle = theme.roomRugBase
      ctx.fillRect(0, 0, size, size)
      for (let y = 0; y < size; y += 4) {
        ctx.fillStyle = theme.isLight ? 'rgba(130,115,95,0.06)' : 'rgba(255,255,255,0.025)'
        ctx.fillRect(0, y, size, 1)
      }
      for (let x = 0; x < size; x += 4) {
        ctx.fillStyle = theme.isLight ? 'rgba(255,252,245,0.16)' : 'rgba(0,0,0,0.12)'
        ctx.fillRect(x, 0, 1, size)
      }
    }
    const tex = new THREE.CanvasTexture(canvas)
    tex.wrapS = THREE.RepeatWrapping
    tex.wrapT = THREE.RepeatWrapping
    tex.repeat.set(8, 8)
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

    const nextDeskWood = this.createDeskWoodTexture(t)
    this.matDesk.color.set('#ffffff')
    this.matDesk.map = nextDeskWood
    this.matDesk.needsUpdate = true
    this.deskWoodTex?.dispose()
    this.deskWoodTex = nextDeskWood

    const nextRugWeave = this.createRugWeaveTexture(t)
    this.matRug.color.set('#ffffff')
    this.matRug.map = nextRugWeave
    this.matRug.needsUpdate = true
    this.rugWeaveTex?.dispose()
    this.rugWeaveTex = nextRugWeave

    this.matDeskMat.color.set(t.deskMat)
    this.matLeg.color.set(t.deskLeg)
    this.matChairFabric.color.set(t.chairFabric)
    this.matChairFrame.color.set(t.chairFrame)
    this.matFrame.color.set(t.monitorFrame)
    this.matMug.color.set(t.mugColor)
    this.matNotebook.color.set(t.isLight ? '#dfd6c8' : '#2d3748')
    this.matPot.color.set(t.potColor)
    this.matLeaf.color.set(t.plantFoliage)
    this.matLeafAlt.color.set(t.plantFoliageAlt)
    this.matLampMetal.color.set(t.lampMetal)
    this.matLampBulb.color.set(t.deskLampEmissive)
    this.matLampBulb.emissive.set(t.deskLampEmissive)
    this.matLampBulb.emissiveIntensity = t.isLight ? 0.35 : 1.35
    this.matShaniuGold.color.set(t.shaniuGold)
    this.matShaniuGold.emissive.set(t.shaniuBronze)
    this.matShaniuGold.emissiveIntensity = t.isLight ? 0.14 : 0.38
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
      this.geoDeskLegPost,
      this.geoDeskLegRunner,
      this.geoDeskModesty,
      this.geoMonitorFrame,
      this.geoMonitorScreen,
      this.geoMonitorStand,
      this.geoMonitorBase,
      this.geoMonitorBias,
      this.geoKeyboard,
      this.geoMouse,
      this.geoNotebook,
      this.geoMug,
      this.geoLampBase,
      this.geoLampPole,
      this.geoLampArm,
      this.geoLampShade,
      this.geoLampBulb,
      this.geoChairSeat,
      this.geoChairBack,
      this.geoChairSpine,
      this.geoChairArm,
      this.geoChairArmPost,
      this.geoChairStem,
      this.geoChairSpoke,
      this.geoChairCaster,
      this.geoHead,
      this.geoNeck,
      this.geoHairDome,
      this.geoHairBack,
      this.geoEye,
      this.geoTorso,
      this.geoShoulders,
      this.geoCollar,
      this.geoUpperArm,
      this.geoForearm,
      this.geoHand,
      this.geoThigh,
      this.geoCalf,
      this.geoShoe,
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
      this.matNotebook,
      this.matMug,
      this.matChairFabric,
      this.matChairFrame,
      this.matEye,
      this.matPants,
      this.matShoe,
      this.matRug,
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
    ])
  }

  private clearSceneGroups() {
    this.clearGroupDisposables(this.promenadeGroup)
    this.clearGroupDisposables(this.roomsGroup)
    this.clearGroupDisposables(this.workersGroup)
    this.clearGroupDisposables(this.racksGroup)
    this.clearGroupDisposables(this.linksGroup)
    this.clearGroupDisposables(this.socialGroup)
    this.clearGroupDisposables(this.petGroup)
    this.clearGroupDisposables(this.bossGroup)
    this.clearGroupDisposables(this.weatherGroup)
    this.workerRigs = []
    this.linkRigs = []
    this.roomAnchors = []
    this.hubCommanderHalo = null
    this.socialHandles = null
    this.roboCatRig = null
    this.bossAvatarRig = null
    this.weatherHandle = null
    this.animatedDeskProps = []
    this.rackHitMeshes = []
    this.bellHitMeshes = []
  }

  private clearGroupDisposables(group: THREE.Group) {
    const sharedGeos = this.getSharedGeometries()
    const sharedMats = this.getSharedMaterials()
    const protectedTextures = new Set<THREE.Texture | null>([
      this.workingScreenTex,
      this.commanderWingTex,
      this.contactShadowTex,
    ])

    group.traverse((obj) => {
      if (obj instanceof THREE.InstancedMesh) obj.dispose()
      if (
        obj instanceof THREE.Mesh ||
        obj instanceof THREE.Line ||
        obj instanceof THREE.LineSegments ||
        obj instanceof THREE.Points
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

  private refreshWallScreen(snapshot: WorldSnapshot, force = false) {
    if (!this.wallScreenCtx) return
    const digest = wallScreenDigest(snapshot, this.theme.isLight, this.wallScreenHovered)
    if (!force && digest === this.wallScreenKey) return
    this.wallScreenKey = digest
    paintWallScreen(this.wallScreenCtx, snapshot, this.theme.isLight, this.wallScreenHovered)
    this.wallScreenTex.needsUpdate = true
  }

  public updateSnapshot(snapshot: WorldSnapshot) {
    this.lastSnapshot = snapshot
    // Celebrate workers who just completed a live turn or approval cleanly
    for (const w of snapshot.workers) {
      const prev = this.prevWorkerStatuses.get(w.key)
      if ((prev === 'working' || prev === 'approval') && w.status === 'idle') {
        this.sparkleRig.trigger(w.x, 1.55, w.z, 0x34d399)
        this.behavior.triggerWorkerWave(w.key, 1.8)
      }
      this.prevWorkerStatuses.set(w.key, w.status)
    }

    // Live mission board updates even when 3D geometry is unchanged.
    this.refreshWallScreen(snapshot)
    const key = JSON.stringify([snapshot.mode, snapshot.rooms, snapshot.racks, snapshot.links,
      snapshot.telemetry.evolutionCommitted24h,
      snapshot.workers.map(w => [w.key, w.x, w.z, w.facingYaw, w.status, w.isHubCommander,
        w.badge, w.accessory, w.roleCategory, w.shirtColor, w.hairColor, w.skinColor])])
    if (key === this.geometryKey) return
    this.geometryKey = key
    const bounds = computeWorldBounds(snapshot)
    const resized = !this.lastBounds || bounds.spanX !== this.lastBounds.spanX ||
      bounds.spanZ !== this.lastBounds.spanZ || bounds.centerX !== this.lastBounds.centerX ||
      bounds.centerZ !== this.lastBounds.centerZ
    this.lastBounds = bounds
    this.fitShadowCamera(bounds)
    this.renderSnapshotScene(snapshot)

    if (this.lastModeFramed === null || (resized && this.overviewActive && this.lastModeFramed === snapshot.mode)) {
      this.snapToOverview(bounds)
    } else if (this.lastModeFramed !== snapshot.mode) {
      this.resetOverview()
    }
    this.lastModeFramed = snapshot.mode
  }

  private renderSnapshotScene(snapshot: WorldSnapshot) {
    this.clearSceneGroups()
    const bounds = this.lastBounds ?? computeWorldBounds(snapshot)
    const interiorKey = JSON.stringify([this.theme.id, bounds,
      snapshot.rooms.map(r => [r.x, r.z, r.width, r.depth, r.isHub]),
      snapshot.racks.map(r => [r.x, r.z, r.online])])
    if (this.interiorKey !== interiorKey) {
      this.clearGroupDisposables(this.interior)
      buildInterior(this.interior, snapshot, bounds, this.theme.skyStyle)
      this.interiorKey = interiorKey
    }
    const pose = wallScreenPose(snapshot, bounds)
    this.wallScreenMesh.position.set(pose.x, pose.y, pose.z)
    this.wallScreenMesh.visible = true
    this.refreshWallScreen(snapshot)
    const hubRoomIds = new Set(
      snapshot.rooms.filter((r) => r.isHub || r.id === 'hub-core').map((r) => r.id),
    )
    this.buildGrandPromenade(snapshot, bounds)
    this.buildRooms(snapshot.rooms)
    this.buildRacks(snapshot.racks)
    this.socialHandles = buildSocialAlcoves(
      this.socialGroup,
      bounds,
      snapshot,
      this.theme,
      this.contactShadowTex,
      {
        deskMat: this.matDesk,
        goldMat: this.matShaniuGold,
        frameMat: this.matFrame,
      },
    )
    this.behavior.configure(bounds, snapshot, this.socialHandles)
    this.behavior.syncWorkers(snapshot.workers, this.selectedKey)
    this.buildWorkers(snapshot.workers, hubRoomIds)
    this.roboCatRig = buildRoboCat(this.theme, this.contactShadowTex, this.matShaniuGold)
    const catPose = this.behavior.getCatPose()
    this.roboCatRig.root.position.set(catPose.x, 0.01, catPose.z)
    this.roboCatRig.root.rotation.y = catPose.yaw
    this.petGroup.add(this.roboCatRig.root)

    this.bossAvatarRig = buildBossAvatar(this.theme, this.contactShadowTex, this.matShaniuGold)
    const bossPose = this.behavior.getBossPose()
    this.bossAvatarRig.root.visible = bossPose.active
    this.bossAvatarRig.root.position.set(bossPose.x, 0.01, bossPose.z)
    this.bossAvatarRig.root.rotation.y = bossPose.yaw
    this.bossGroup.add(this.bossAvatarRig.root)

    // Collect interactive command-bell hitboxes built on Shaniu's desk
    this.bellHitMeshes = []
    this.workersGroup.traverse((obj) => {
      if (obj.userData?.interactiveKind === 'command-bell') {
        this.bellHitMeshes.push(obj)
      }
    })

    this.weatherHandle = createWeatherSystem(bounds, this.theme)
    if (this.weatherHandle) {
      this.weatherGroup.add(this.weatherHandle.group)
    }

    this.buildLinks(snapshot.links, hubRoomIds)
    this.syncSelectionAndHoverRings()
    this.projectWorkers()
  }

  private fitShadowCamera(bounds: WorldBounds) {
    const inner = interiorBounds(bounds)
    this.keyLight.target.position.set(inner.x, 0, inner.z)
    this.keyLight.target.updateMatrixWorld()

    const [kx, ky, kz] = this.theme.keyPosition
    this.keyLight.position.set(inner.x + kx, ky, inner.z + kz)

    const halfX = Math.max(10, inner.width * 0.58)
    const halfZ = Math.max(10, inner.depth * 0.62)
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
    const { width, depth, x, z } = interiorBounds(bounds)
    const halfFov = Math.tan(THREE.MathUtils.degToRad(this.camera.fov / 2))
    const slope = 0.68
    const horizontal = Math.cos(slope)
    const vertical = Math.sin(slope)
    // Fit the desks and high window line, allowing for the perspective of the front row.
    const extent = Math.max(0, depth / 2 - 2.4)
    const byWidth = (width / 2) / (halfFov * this.camera.aspect * 0.95) + horizontal * extent
    const byHeight = (vertical * depth / 2 + horizontal * 1.9) / (halfFov * 0.81)
    const distance = Math.min(58, Math.max(14, byHeight, byWidth))
    const target = new THREE.Vector3(x, 1.25, z + depth * 0.1)
    const pos = target.clone().add(new THREE.Vector3(0, vertical * distance, horizontal * distance))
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

    const inner = interiorBounds(bounds)
    const hubRadius = Math.max(hubRoom.width, hubRoom.depth) * 0.48
    const hubEdgeZ = hubRoom.z + hubRadius + 0.34
    const frontZ = Math.min(inner.front - 0.16, Math.max(hubEdgeZ + 1.5, bounds.maxZ + 0.45))
    const length = frontZ - hubEdgeZ
    if (length <= 0.25) return

    // Flush honed-stone / wool architectural runner clamped strictly inside cutaway bounds
    const runnerMat = new THREE.MeshStandardMaterial({
      color: t.promenadeSlab,
      roughness: 0.84,
      metalness: 0.03,
    })
    const runner = new THREE.Mesh(
      new RoundedBoxGeometry(2.36, 0.016, length, 2, 0.006),
      runnerMat,
    )
    runner.position.set(hubRoom.x, 0.009, hubEdgeZ + length / 2)
    runner.receiveShadow = true
    this.promenadeGroup.add(runner)

    // Subtle brushed-brass perimeter inlay strips along the runner sides
    for (const side of [-1, 1]) {
      const strip = new THREE.Mesh(
        new THREE.BoxGeometry(0.024, 0.018, length - 0.08),
        this.matShaniuGold,
      )
      strip.position.set(hubRoom.x + side * 1.15, 0.01, hubEdgeZ + length / 2)
      this.promenadeGroup.add(strip)
    }
  }

  private buildHubSanctuary(room: WorldRoom) {
    const t = this.theme
    const R = Math.max(room.width, room.depth) * 0.48
    const group = new THREE.Group()
    group.position.set(room.x, 0, room.z)

    // 1. Sleek dual-tier architectural circular dais (total elevation y = 0.40m)
    const riserMat = new THREE.MeshStandardMaterial({
      color: t.hubRiser,
      roughness: t.isLight ? 0.56 : 0.62,
      metalness: t.isLight ? 0.1 : 0.24,
    })
    const deckMat = new THREE.MeshStandardMaterial({
      color: t.roomPlinth,
      roughness: t.isLight ? 0.62 : 0.58,
      metalness: t.isLight ? 0.04 : 0.12,
    })
    const lowerTier = new THREE.Mesh(new THREE.CylinderGeometry(R, R + 0.16, 0.2, 60), riserMat)
    lowerTier.position.y = 0.1
    lowerTier.castShadow = true
    lowerTier.receiveShadow = true

    const upperRadius = R * 0.87
    const upperTier = new THREE.Mesh(
      new THREE.CylinderGeometry(upperRadius, R * 0.91, 0.2, 60),
      deckMat,
    )
    upperTier.position.y = 0.3
    upperTier.castShadow = true
    upperTier.receiveShadow = true
    group.add(lowerTier, upperTier)

    // 2. Satin-brass perimeter inlay ring + subtle indirect warm cove under upper tier
    const deckInlay = new THREE.Mesh(
      new THREE.TorusGeometry(upperRadius - 0.05, 0.016, 8, 72),
      this.matShaniuGold,
    )
    deckInlay.rotation.x = Math.PI / 2
    deckInlay.position.y = 0.402
    group.add(deckInlay)

    if (!t.isLight) {
      const coveMat = new THREE.MeshBasicMaterial({
        color: 0xffd28a,
        transparent: true,
        opacity: 0.58,
      })
      const cove = new THREE.Mesh(new THREE.TorusGeometry(R * 0.915, 0.014, 8, 64), coveMat)
      cove.rotation.x = Math.PI / 2
      cove.position.y = 0.205
      group.add(cove)
    }

    // 3. Clean 2-step front architectural stone stairs (+Z)
    const step1 = new THREE.Mesh(new RoundedBoxGeometry(2.32, 0.13, 0.42, 2, 0.024), riserMat)
    step1.position.set(0, 0.065, R + 0.12)
    step1.castShadow = true
    step1.receiveShadow = true
    const step2 = new THREE.Mesh(new RoundedBoxGeometry(1.96, 0.14, 0.38, 2, 0.024), deckMat)
    step2.position.set(0, 0.2, R * 0.91)
    step2.castShadow = true
    step2.receiveShadow = true
    group.add(step1, step2)

    // 4. Curved slatted walnut & stone architectural rear half-wall with satin-brass rail
    const arcR = upperRadius * 0.94
    const innerR = arcR - 0.055
    const outerR = arcR + 0.055
    const startA = Math.PI * 0.14
    const endA = Math.PI * 0.86
    const crescent = new THREE.Shape()
    crescent.absarc(0, 0, outerR, startA, endA, false)
    crescent.lineTo(Math.cos(endA) * innerR, Math.sin(endA) * innerR)
    crescent.absarc(0, 0, innerR, endA, startA, true)
    crescent.closePath()

    const parapetGeo = new THREE.ExtrudeGeometry(crescent, {
      depth: 0.56,
      bevelEnabled: true,
      bevelThickness: 0.016,
      bevelSize: 0.016,
      bevelSegments: 2,
      curveSegments: 32,
    })
    const parapetMat = new THREE.MeshStandardMaterial({
      color: t.roomParapet,
      roughness: 0.72,
      metalness: 0.06,
    })
    const parapet = new THREE.Mesh(parapetGeo, parapetMat)
    parapet.rotation.x = -Math.PI / 2
    parapet.position.y = 0.4
    parapet.castShadow = true
    parapet.receiveShadow = true
    group.add(parapet)

    // Decorative vertical timber slats hugging the rear arc
    const slatGeo = new THREE.BoxGeometry(0.045, 0.54, 0.028)
    const slatCount = 26
    for (let i = 0; i <= slatCount; i++) {
      const a = startA + ((endA - startA) * i) / slatCount
      const slat = new THREE.Mesh(slatGeo, this.matDesk)
      slat.position.set(Math.cos(a) * (innerR - 0.012), 0.68, -Math.sin(a) * (innerR - 0.012))
      slat.rotation.y = a - Math.PI / 2
      group.add(slat)
    }

    // Curved brass top rail on the rear half-wall
    const rail = new THREE.Mesh(
      new THREE.TorusGeometry(arcR, 0.018, 8, 48, endA - startA),
      this.matShaniuGold,
    )
    rail.rotation.x = -Math.PI / 2
    rail.rotation.z = startA
    rail.position.y = 0.98
    group.add(rail)

    // 5. Sleek flush architectural floor nameplate inlaid right in front of the stairs
    const plaqueTex = this.createGroundPlaqueTexture(room, true)
    const plaqueFrame = new THREE.Mesh(
      new RoundedBoxGeometry(1.76, 0.024, 0.44, 2, 0.008),
      this.matShaniuGold,
    )
    plaqueFrame.position.set(0, 0.018, R + 0.62)
    plaqueFrame.receiveShadow = true
    const plaqueFace = new THREE.Mesh(
      new THREE.PlaneGeometry(1.68, 0.39),
      new THREE.MeshBasicMaterial({ map: plaqueTex }),
    )
    plaqueFace.rotation.x = -Math.PI / 2
    plaqueFace.position.set(0, 0.032, R + 0.62)
    group.add(plaqueFrame, plaqueFace)

    // 6. Flanking sculptural potted plants on rear arc corners
    const cornerDist = upperRadius * 0.74
    for (const angle of [Math.PI * 0.79, Math.PI * 0.21]) {
      const plantGroup = this.createPlantGroup()
      plantGroup.position.set(Math.cos(angle) * cornerDist, 0.4, -Math.sin(angle) * cornerDist)
      group.add(plantGroup)
    }

    this.roomsGroup.add(group)
  }

  private createPlantGroup(): THREE.Group {
    const plantGroup = new THREE.Group()
    const pot = new THREE.Mesh(this.geoPot, this.matPot)
    pot.position.y = 0.15
    pot.castShadow = true
    pot.receiveShadow = true
    const soil = new THREE.Mesh(this.geoSoil, this.matSoil)
    soil.position.y = 0.295
    const stem = new THREE.Mesh(this.geoStem, this.matStem)
    stem.position.y = 0.44
    const leaf1 = new THREE.Mesh(this.geoLeafBig, this.matLeaf)
    leaf1.position.set(0, 0.64, 0)
    leaf1.castShadow = true
    const leaf2 = new THREE.Mesh(this.geoLeafMed, this.matLeafAlt)
    leaf2.position.set(-0.11, 0.57, 0.05)
    leaf2.castShadow = true
    const leaf3 = new THREE.Mesh(this.geoLeafMed, this.matLeaf)
    leaf3.position.set(0.11, 0.6, -0.04)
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

      // 1. Low-profile architectural woven area rug & flush chamfered stone/metal border (y = 0.04m)
      const borderGeo = new RoundedBoxGeometry(room.width, 0.032, room.depth, 2, 0.012)
      const borderMat = new THREE.MeshStandardMaterial({
        color: t.islandOutline,
        roughness: t.isLight ? 0.68 : 0.62,
        metalness: t.isLight ? 0.16 : 0.24,
      })
      const border = new THREE.Mesh(borderGeo, borderMat)
      border.position.y = 0.016
      border.receiveShadow = true
      group.add(border)

      const rugGeo = new RoundedBoxGeometry(room.width - 0.14, 0.024, room.depth - 0.14, 2, 0.01)
      const rug = new THREE.Mesh(rugGeo, this.matRug)
      rug.position.y = 0.028
      rug.receiveShadow = true
      group.add(rug)

      // Record front-center 2D overlay anchor inside the room's own front rug margin
      // so multi-row campuses never drape captions over the credenza of the row in front.
      this.roomAnchors.push({
        id: room.id,
        pos: new THREE.Vector3(room.x, 0.06, room.z + room.depth / 2 - 0.1),
      })

      // 2. Refined architectural hairline front status bar (silent when idle)
      if (room.approvalCount > 0 || room.workingCount > 0) {
        const indColor = room.approvalCount > 0 ? 0xf59e0b : 0x10b981
        const indMat = new THREE.MeshStandardMaterial({
          color: indColor,
          emissive: indColor,
          emissiveIntensity: t.isLight ? 0.3 : 0.95,
          roughness: 0.3,
        })
        const ind = new THREE.Mesh(
          new THREE.BoxGeometry(Math.min(1.8, room.width * 0.44), 0.014, 0.036),
          indMat,
        )
        ind.position.set(0, 0.036, room.depth / 2 - 0.022)
        group.add(ind)
      }

      this.roomsGroup.add(group)
    }
  }

  private buildRacks(racks: WorldRack[]) {
    const t = this.theme
    for (const rack of racks) {
      const group = new THREE.Group()
      group.position.set(rack.x, 0, rack.z)

      // Sleek dark anodized titanium server cabinet
      const body = new THREE.Mesh(this.geoMonolith, this.matRack)
      body.position.y = 1.02
      body.castShadow = true
      body.receiveShadow = true
      group.add(body)

      const cap = new THREE.Mesh(this.geoMonolithCap, this.matRackTrim)
      cap.position.y = 2.055
      cap.castShadow = true
      group.add(cap)

      // Subtle top status LED + dark glass engraved header bar
      const ledColor = rack.online ? 0x10b981 : 0x64748b
      const ledMat = new THREE.MeshStandardMaterial({
        color: ledColor,
        emissive: ledColor,
        emissiveIntensity: rack.online ? (t.isLight ? 0.45 : 1.15) : 0.08,
      })
      const led = new THREE.Mesh(this.geoMonolithLed, ledMat)
      led.position.set(-0.33, 1.84, 0.388)
      group.add(led)

      const labelCanvas = document.createElement('canvas')
      labelCanvas.width = 256
      labelCanvas.height = 48
      const ctx = labelCanvas.getContext('2d')
      if (ctx) {
        ctx.fillStyle = '#111824'
        ctx.fillRect(0, 0, 256, 48)
        ctx.strokeStyle = 'rgba(207, 162, 93, 0.38)'
        ctx.lineWidth = 2
        ctx.strokeRect(2, 2, 252, 44)
        ctx.fillStyle = '#e5e7eb'
        ctx.font = '600 19px ui-monospace, Menlo, monospace'
        ctx.textBaseline = 'middle'
        ctx.fillText(rack.name.slice(0, 14), 16, 24)
      }
      const labelTex = this.applyCrispTexture(new THREE.CanvasTexture(labelCanvas))
      const labelMesh = new THREE.Mesh(
        new THREE.PlaneGeometry(0.68, 0.13),
        new THREE.MeshBasicMaterial({ map: labelTex }),
      )
      labelMesh.position.set(0.06, 1.84, 0.386)
      group.add(labelMesh)

      const rackHit = new THREE.Mesh(
        new THREE.BoxGeometry(1.06, 2.15, 0.92),
        this.matHit,
      )
      rackHit.position.set(0, 1.05, 0)
      rackHit.userData.rackId = rack.id
      group.add(rackHit)
      this.rackHitMeshes.push(rackHit)

      this.racksGroup.add(group)
    }
  }

  private buildAccessory(headGroup: THREE.Group, worker: WorldWorker) {
    const acc = worker.accessory ?? 'none'
    if (acc === 'none') return

    if (acc === 'headphones') {
      const band = new THREE.Mesh(this.geoHeadband, this.matAccessoryDark)
      band.position.set(0, 0.025, 0)
      const leftCup = new THREE.Mesh(this.geoEarCup, this.matAccessoryDark)
      leftCup.rotation.z = Math.PI / 2
      leftCup.position.set(-0.145, -0.005, 0)
      const rightCup = new THREE.Mesh(this.geoEarCup, this.matAccessoryDark)
      rightCup.rotation.z = Math.PI / 2
      rightCup.position.set(0.145, -0.005, 0)
      headGroup.add(band, leftCup, rightCup)
    } else if (acc === 'glasses') {
      const leftLens = new THREE.Mesh(this.geoGlassLens, this.matAccessoryDark)
      leftLens.position.set(-0.044, 0.008, 0.13)
      const rightLens = new THREE.Mesh(this.geoGlassLens, this.matAccessoryDark)
      rightLens.position.set(0.044, 0.008, 0.13)
      const bridge = new THREE.Mesh(this.geoGlassBridge, this.matAccessoryDark)
      bridge.position.set(0, 0.012, 0.132)
      headGroup.add(leftLens, rightLens, bridge)
    } else if (acc === 'visor') {
      const visor = new THREE.Mesh(this.geoVisor, this.matAccessoryDark)
      visor.position.set(0, 0.01, 0)
      headGroup.add(visor)
    } else if (acc === 'crown') {
      const ring = new THREE.Mesh(this.geoCrownRing, this.matShaniuGold)
      ring.rotation.x = Math.PI / 2
      ring.position.set(0, 0.15, 0)
      const peakFront = new THREE.Mesh(this.geoCrownPeak, this.matShaniuGold)
      peakFront.position.set(0, 0.185, 0.095)
      const peakLeft = new THREE.Mesh(this.geoCrownPeak, this.matShaniuGold)
      peakLeft.position.set(-0.082, 0.185, -0.046)
      const peakRight = new THREE.Mesh(this.geoCrownPeak, this.matShaniuGold)
      peakRight.position.set(0.082, 0.185, -0.046)
      headGroup.add(ring, peakFront, peakLeft, peakRight)
    } else if (acc === 'cap') {
      const capMat = new THREE.MeshStandardMaterial({ color: worker.shirtColor, roughness: 0.78 })
      const crown = new THREE.Mesh(this.geoCapCrown, capMat)
      crown.position.set(0, 0.032, 0)
      const brim = new THREE.Mesh(this.geoCapBrim, capMat)
      brim.position.set(0, 0.045, 0.135)
      headGroup.add(crown, brim)
    }
  }

  private buildWorkers(workers: WorldWorker[], hubRoomIds: Set<string>) {
    const t = this.theme
    for (const worker of workers) {
      const inHubSanctuary = hubRoomIds.has(worker.roomId)
      const deckY = inHubSanctuary ? 0.4 : 0.04
      const isCommander = Boolean(worker.isHubCommander)
      const root = new THREE.Group()
      root.position.set(worker.x, deckY, worker.z)
      root.rotation.y = worker.facingYaw

      // 1. Sleek architectural woodgrain desk + steel sled-frame legs + stitched desk pad
      const deskTop = new THREE.Mesh(this.geoDeskTop, this.matDesk)
      deskTop.position.set(0, 0.73, -0.14)
      deskTop.castShadow = true
      deskTop.receiveShadow = true
      root.add(deskTop)

      const deskMat = new THREE.Mesh(this.geoDeskMat, this.matDeskMat)
      deskMat.position.set(isCommander ? 0 : 0.06, 0.758, 0.0)
      deskMat.receiveShadow = true
      root.add(deskMat)

      // Architectural rectangular steel loop legs on left & right + subtle cable modesty bar
      for (const sx of [-0.72, 0.72] as const) {
        for (const sz of [-0.46, 0.18] as const) {
          const post = new THREE.Mesh(this.geoDeskLegPost, this.matLeg)
          post.position.set(sx, 0.352, sz)
          post.castShadow = true
          root.add(post)
        }
        const runner = new THREE.Mesh(this.geoDeskLegRunner, this.matLeg)
        runner.position.set(sx, 0.015, -0.14)
        runner.receiveShadow = true
        root.add(runner)
      }
      const modesty = new THREE.Mesh(this.geoDeskModesty, this.matLeg)
      modesty.position.set(0, 0.65, -0.44)
      root.add(modesty)

      if (isCommander) {
        // Curved 3-segment architectural executive command console for Shaniu
        const wingGeo = new RoundedBoxGeometry(0.72, 0.048, 0.52, 3, 0.016)
        for (const dir of [-1, 1] as const) {
          const wingGroup = new THREE.Group()
          wingGroup.position.set(dir * 0.96, 0, 0.06)
          wingGroup.rotation.y = -dir * 0.42
          const wingTop = new THREE.Mesh(wingGeo, this.matDesk)
          wingTop.position.y = 0.73
          wingTop.castShadow = true
          wingTop.receiveShadow = true
          const outerPost = new THREE.Mesh(this.geoDeskLegPost, this.matLeg)
          outerPost.position.set(dir * 0.26, 0.352, 0.1)
          outerPost.castShadow = true
          wingGroup.add(wingTop, outerPost)
          root.add(wingGroup)
        }
      }

      // Minimalist architectural brass desk lamp (present in both themes; warmly glowing at night)
      // On the 3-monitor executive desk, mount on the outer-front corner of the right wing
      // so the brass shade never clips into the angled right wing display.
      const lampGroup = new THREE.Group()
      if (isCommander) {
        lampGroup.position.set(1.12, 0.754, 0.25)
        lampGroup.rotation.y = -0.82
      } else {
        lampGroup.position.set(0.64, 0.754, -0.36)
      }
      const lBase = new THREE.Mesh(this.geoLampBase, this.matLampMetal)
      lBase.position.y = 0.009
      const lPole = new THREE.Mesh(this.geoLampPole, this.matLampMetal)
      lPole.position.y = 0.16
      lPole.rotation.z = 0.16
      const lArm = new THREE.Mesh(this.geoLampArm, this.matLampMetal)
      lArm.position.set(-0.08, 0.33, 0.04)
      lArm.rotation.z = 1.05
      const lShade = new THREE.Mesh(this.geoLampShade, this.matLampMetal)
      lShade.position.set(-0.16, 0.3, 0.07)
      lShade.rotation.z = 0.42
      const lBulb = new THREE.Mesh(this.geoLampBulb, this.matLampBulb)
      lBulb.position.set(-0.17, 0.27, 0.07)
      lampGroup.add(lBase, lPole, lArm, lShade, lBulb)
      if (t.lampGlowOpacity > 0.1) {
        const coneMat = new THREE.MeshBasicMaterial({
          color: t.deskLampEmissive,
          transparent: true,
          opacity: t.lampGlowOpacity,
          depthWrite: false,
          side: THREE.DoubleSide,
        })
        const cone = new THREE.Mesh(new THREE.ConeGeometry(0.24, 0.32, 16, 1, true), coneMat)
        cone.position.set(-0.17, 0.12, 0.07)
        lampGroup.add(cone)
      }
      root.add(lampGroup)

      // Soft architectural Contact AO grounding the desk & chair onto the rug/floor
      const deskShadow = createContactShadowPlane(
        isCommander ? 2.85 : 2.15,
        1.75,
        this.contactShadowTex,
        t.isLight ? 0.56 : 0.78,
      )
      deskShadow.position.set(0, 0.004, 0.05)
      root.add(deskShadow)

      // Distinct occupational desk prop kit per agent category
      const roleAnimated = attachRoleDeskProps(
        root,
        worker.roleCategory ?? (isCommander ? 'hub' : 'general'),
        isCommander,
        t,
        {
          frameMat: this.matFrame,
          goldMat: this.matShaniuGold,
          potMat: this.matPot,
          leafMat: this.matLeaf,
        },
      )
      this.animatedDeskProps.push(...roleAnimated)

      // 2. Ultra-thin architectural monitor(s) facing the seated worker (+Z)
      const screenMat =
        this.screenMaterials.get(worker.status) ?? this.screenMaterials.get('idle')!

      if (isCommander) {
        const centerMon = new THREE.Group()
        centerMon.position.set(0, 1.04, -0.36)
        const cFrame = new THREE.Mesh(this.geoMonitorFrame, this.matFrame)
        cFrame.castShadow = true
        const cScreen = new THREE.Mesh(this.geoMonitorScreen, screenMat)
        cScreen.position.z = 0.018
        const cStand = new THREE.Mesh(this.geoMonitorStand, this.matChairFrame)
        cStand.position.set(0, -0.2, -0.022)
        const cBase = new THREE.Mesh(this.geoMonitorBase, this.matChairFrame)
        cBase.position.set(0, -0.28, -0.014)
        centerMon.add(cFrame, cScreen, cStand, cBase)
        root.add(centerMon)

        const sideFrameGeo = new RoundedBoxGeometry(0.68, 0.4, 0.03, 2, 0.012)
        const sideScreenGeo = new THREE.PlaneGeometry(0.63, 0.35)
        const sideMat = this.commanderWingTex
          ? new THREE.MeshBasicMaterial({ map: this.commanderWingTex })
          : screenMat
        for (const [sx, syaw] of [
          [-0.8, 0.44],
          [0.8, -0.44],
        ] as const) {
          const sMon = new THREE.Group()
          sMon.position.set(sx, 1.02, -0.14)
          sMon.rotation.y = syaw
          const sFrame = new THREE.Mesh(sideFrameGeo, this.matFrame)
          sFrame.castShadow = true
          const sScreen = new THREE.Mesh(sideScreenGeo, sideMat)
          sScreen.position.z = 0.017
          const sStand = new THREE.Mesh(this.geoMonitorStand, this.matChairFrame)
          sStand.position.set(0, -0.19, -0.02)
          sMon.add(sFrame, sScreen, sStand)
          root.add(sMon)
        }
      } else {
        const monitorGroup = new THREE.Group()
        monitorGroup.position.set(-0.16, 1.02, -0.34)
        monitorGroup.rotation.y = 0.16
        const frame = new THREE.Mesh(this.geoMonitorFrame, this.matFrame)
        frame.castShadow = true
        const screen = new THREE.Mesh(this.geoMonitorScreen, screenMat)
        screen.position.z = 0.018
        const stand = new THREE.Mesh(this.geoMonitorStand, this.matChairFrame)
        stand.position.set(0, -0.19, -0.022)
        const mBase = new THREE.Mesh(this.geoMonitorBase, this.matChairFrame)
        mBase.position.set(0, -0.26, -0.014)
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
            emissiveIntensity: t.isLight ? 0.38 : 1.05,
          })
          const biasBar = new THREE.Mesh(this.geoMonitorBias, biasMat)
          biasBar.position.set(0, 0.02, -0.022)
          monitorGroup.add(biasBar)
        }
        root.add(monitorGroup)
      }

      // 3. Refined workspace peripherals: slim keyboard, ergonomic mouse, ceramic mug, notebook
      const charX = isCommander ? 0 : 0.12
      const kb = new THREE.Mesh(this.geoKeyboard, this.matPeriph)
      kb.position.set(charX, 0.764, 0.04)
      kb.rotation.y = isCommander ? 0 : -0.1
      const mouse = new THREE.Mesh(this.geoMouse, this.matPeriph)
      mouse.position.set(charX + 0.3, 0.764, 0.05)
      const mug = new THREE.Mesh(this.geoMug, this.matMug)
      mug.position.set(-0.62, 0.804, 0.05)
      mug.castShadow = true
      const notebook = new THREE.Mesh(this.geoNotebook, this.matNotebook)
      notebook.position.set(-0.44, 0.761, -0.02)
      notebook.rotation.y = 0.14
      root.add(kb, mouse, mug, notebook)

      // 5. Articulated architectural character mounted on a world-space avatarRoot
      // so idle workers can smoothly stand up, stroll to the coffee bar / wall screen, and return!
      const chairYaw = isCommander ? 0 : -0.14
      const chair = new THREE.Group()
      chair.position.set(charX, 0, 0.46)
      chair.rotation.y = chairYaw

      const seat = new THREE.Mesh(this.geoChairSeat, this.matChairFabric)
      seat.position.y = 0.435
      seat.castShadow = true
      seat.receiveShadow = true

      const cBack = new THREE.Mesh(this.geoChairBack, this.matChairFabric)
      cBack.position.set(0, 0.71, 0.21)
      cBack.rotation.x = 0.12
      cBack.castShadow = true

      const spine = new THREE.Mesh(this.geoChairSpine, this.matChairFrame)
      spine.position.set(0, 0.56, 0.22)
      spine.rotation.x = -0.14

      const stem = new THREE.Mesh(this.geoChairStem, this.matChairFrame)
      stem.position.y = 0.23

      for (const side of [-1, 1] as const) {
        const armPost = new THREE.Mesh(this.geoChairArmPost, this.matChairFrame)
        armPost.position.set(side * 0.23, 0.52, 0.04)
        const armPad = new THREE.Mesh(this.geoChairArm, this.matChairFabric)
        armPad.position.set(side * 0.23, 0.61, 0.02)
        chair.add(armPost, armPad)
      }

      for (let i = 0; i < 5; i++) {
        const angle = (i * Math.PI * 2) / 5
        const spoke = new THREE.Mesh(this.geoChairSpoke, this.matChairFrame)
        spoke.position.set(Math.sin(angle) * 0.115, 0.044, Math.cos(angle) * 0.115)
        spoke.rotation.y = angle
        const caster = new THREE.Mesh(this.geoChairCaster, this.matAccessoryDark)
        caster.rotation.z = Math.PI / 2
        caster.position.set(Math.sin(angle) * 0.225, 0.022, Math.cos(angle) * 0.225)
        chair.add(spoke, caster)
      }

      chair.add(seat, cBack, spine, stem)
      root.add(chair)

      const cosY = Math.cos(worker.facingYaw)
      const sinY = Math.sin(worker.facingYaw)
      const homeAvatarPos = new THREE.Vector3(
        worker.x + charX * cosY + 0.43 * sinY,
        deckY,
        worker.z - charX * sinY + 0.43 * cosY,
      )
      const homeAvatarYaw = worker.facingYaw + Math.PI + chairYaw

      const avatarRoot = new THREE.Group()
      avatarRoot.position.copy(homeAvatarPos)
      avatarRoot.rotation.y = homeAvatarYaw

      const walkShadow = createContactShadowPlane(0.68, 0.68, this.contactShadowTex, t.isLight ? 0.5 : 0.72)
      walkShadow.visible = false
      avatarRoot.add(walkShadow)

      const charGroup = new THREE.Group()
      charGroup.position.set(0, 0.465, 0)
      if (isCommander) {
        charGroup.scale.setScalar(1.08)
      }

      const shirtMat = new THREE.MeshStandardMaterial({
        color: isCommander ? (t.isLight ? '#e4dac9' : '#d2c6b4') : worker.shirtColor,
        roughness: isCommander ? 0.88 : 0.72,
      })
      const skinMat = new THREE.MeshStandardMaterial({ color: worker.skinColor, roughness: 0.62 })
      const hairMat = new THREE.MeshStandardMaterial({ color: worker.hairColor, roughness: 0.78 })

      // Tailored upper body (cozy knitted hoodie for Shaniu; tailored studio shirt for specialists)
      const torso = new THREE.Mesh(this.geoTorso, shirtMat)
      torso.position.set(0, 0.24, 0)
      torso.castShadow = true
      const shoulders = new THREE.Mesh(this.geoShoulders, shirtMat)
      shoulders.rotation.z = Math.PI / 2
      shoulders.position.set(0, 0.375, 0)
      shoulders.castShadow = true
      const collar = new THREE.Mesh(
        this.geoCollar,
        isCommander ? shirtMat : this.matAccessoryDark,
      )
      collar.position.set(0, 0.44, 0.005)
      const neck = new THREE.Mesh(this.geoNeck, isCommander ? this.matAccessoryDark : skinMat)
      neck.position.set(0, 0.49, 0.01)
      charGroup.add(torso, shoulders, collar, neck)

      // Articulated hips & knees for seamless seated <-> walking transitions
      const makeLeg = (side: -1 | 1) => {
        const hipPivot = new THREE.Group()
        hipPivot.position.set(side * 0.095, 0.035, 0.02)
        hipPivot.rotation.x = -Math.PI / 2
        const thigh = new THREE.Mesh(this.geoThigh, this.matPants)
        thigh.position.set(0, -0.125, 0)
        thigh.castShadow = true

        const kneePivot = new THREE.Group()
        kneePivot.position.set(0, -0.25, 0)
        kneePivot.rotation.x = Math.PI / 2
        const calf = new THREE.Mesh(this.geoCalf, this.matPants)
        calf.position.set(0, -0.175, 0)
        calf.castShadow = true
        const shoe = new THREE.Mesh(this.geoShoe, this.matShoe)
        shoe.position.set(0, -0.37, 0.04)
        kneePivot.add(calf, shoe)
        hipPivot.add(thigh, kneePivot)
        charGroup.add(hipPivot)
        return { hipPivot, kneePivot }
      }
      const leftLeg = makeLeg(-1)
      const rightLeg = makeLeg(1)

      // Articulated arms: upper arm + elbow forearm pivot + sculpted hands (plus hidden handheld mug)
      const leftArmPivot = new THREE.Group()
      leftArmPivot.position.set(-0.205, 0.375, 0.01)
      leftArmPivot.rotation.set(-0.56, 0.14, -0.06)
      const leftUpper = new THREE.Mesh(this.geoUpperArm, shirtMat)
      leftUpper.position.y = -0.105
      leftUpper.castShadow = true
      const leftForearmPivot = new THREE.Group()
      leftForearmPivot.position.set(0, -0.215, 0)
      leftForearmPivot.rotation.x = -1.28
      const leftForearm = new THREE.Mesh(this.geoForearm, shirtMat)
      leftForearm.position.y = -0.105
      leftForearm.castShadow = true
      const leftHand = new THREE.Mesh(this.geoHand, isCommander ? shirtMat : skinMat)
      leftHand.position.set(0, -0.22, 0)
      leftForearmPivot.add(leftForearm, leftHand)
      leftArmPivot.add(leftUpper, leftForearmPivot)

      const rightArmPivot = new THREE.Group()
      rightArmPivot.position.set(0.205, 0.375, 0.01)
      rightArmPivot.rotation.set(-0.56, -0.14, 0.06)
      const rightUpper = new THREE.Mesh(this.geoUpperArm, shirtMat)
      rightUpper.position.y = -0.105
      rightUpper.castShadow = true
      const rightForearmPivot = new THREE.Group()
      rightForearmPivot.position.set(0, -0.215, 0)
      rightForearmPivot.rotation.x = -1.28
      const rightForearm = new THREE.Mesh(this.geoForearm, shirtMat)
      rightForearm.position.y = -0.105
      rightForearm.castShadow = true
      const rightHand = new THREE.Mesh(this.geoHand, isCommander ? shirtMat : skinMat)
      rightHand.position.set(0, -0.22, 0)
      const coffeeMugInHand = new THREE.Mesh(this.geoMug, this.matMug)
      coffeeMugInHand.scale.setScalar(0.85)
      coffeeMugInHand.position.set(0, -0.24, 0.04)
      coffeeMugInHand.visible = false
      rightForearmPivot.add(rightForearm, rightHand, coffeeMugInHand)
      rightArmPivot.add(rightUpper, rightForearmPivot)

      charGroup.add(leftArmPivot, rightArmPivot)

      // Sculpted organic head (Shaniu gets signature Astmora knitted cat-ear hoodie IP head!)
      const headGroup = new THREE.Group()
      headGroup.position.set(0, 0.625, 0.025)
      let leftEye: THREE.Mesh
      let rightEye: THREE.Mesh
      if (isCommander) {
        const pair = buildShaniuIpHead(headGroup, this.matShaniuGold, t.isLight)
        leftEye = pair.leftEye
        rightEye = pair.rightEye
      } else {
        const headMesh = new THREE.Mesh(this.geoHead, skinMat)
        headMesh.scale.set(0.94, 1.07, 1.0)
        headMesh.castShadow = true

        const hairDome = new THREE.Mesh(this.geoHairDome, hairMat)
        hairDome.scale.set(0.98, 1.06, 1.02)
        hairDome.position.set(0, 0.02, -0.012)
        hairDome.castShadow = true

        const hairBack = new THREE.Mesh(this.geoHairBack, hairMat)
        hairBack.scale.set(0.92, 0.86, 0.72)
        hairBack.position.set(0, -0.01, -0.048)
        hairBack.castShadow = true

        leftEye = new THREE.Mesh(this.geoEye, this.matEye)
        leftEye.position.set(-0.042, 0.01, 0.12)
        rightEye = new THREE.Mesh(this.geoEye, this.matEye)
        rightEye.position.set(0.042, 0.01, 0.12)

        headGroup.add(headMesh, hairDome, hairBack, leftEye, rightEye)
        this.buildAccessory(headGroup, worker)
      }
      charGroup.add(headGroup)
      avatarRoot.add(charGroup)

      // Roaming avatar hitbox so clicking a strolling worker anywhere selects them cleanly
      const avatarHitMesh = new THREE.Mesh(
        new THREE.BoxGeometry(0.76, 1.65, 0.76),
        this.matHit,
      )
      avatarHitMesh.position.set(0, 0.85, 0)
      avatarHitMesh.userData.workerKey = worker.key
      avatarRoot.add(avatarHitMesh)
      this.workersGroup.add(avatarRoot)

      // Subtle floating gold architectural halo above Shaniu's cat-ear hoodie
      if (isCommander) {
        const neuralHalo = new THREE.Mesh(
          new THREE.TorusGeometry(0.24, 0.011, 8, 40),
          this.matShaniuGold,
        )
        neuralHalo.position.set(charX, 1.68, 0.43)
        neuralHalo.rotation.x = Math.PI * 0.44
        root.add(neuralHalo)
        this.hubCommanderHalo = neuralHalo
      }

      // Clean Approval Beacon
      let diamondMesh: THREE.Mesh | null = null
      let diamondRing: THREE.Mesh | null = null
      if (worker.status === 'approval') {
        diamondMesh = new THREE.Mesh(this.geoDiamond, this.matDiamond)
        diamondMesh.position.set(charX, isCommander ? 1.88 : 1.56, 0.42)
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
          opacity: t.isLight ? 0.28 : 0.44,
          side: THREE.DoubleSide,
          depthWrite: false,
        })
        statusHalo = new THREE.Mesh(this.geoStatusHalo, haloMat)
        statusHalo.rotation.x = -Math.PI / 2
        statusHalo.position.set(charX, 0.012, 0.14)
        if (isCommander) statusHalo.scale.set(1.22, 1.22, 1)
        root.add(statusHalo)
      }

      // Hover & Selection floor rings
      const hoverRingMat = new THREE.MeshBasicMaterial({
        color: t.isLight ? 0x334155 : 0xe2e8f0,
        transparent: true,
        opacity: 0.36,
        side: THREE.DoubleSide,
        depthWrite: false,
      })
      const hoverRing = new THREE.Mesh(this.geoHoverRing, hoverRingMat)
      hoverRing.rotation.x = -Math.PI / 2
      hoverRing.position.set(charX, 0.015, 0.14)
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
      selectionRing.position.set(charX, 0.018, 0.14)
      selectionRing.visible = false
      root.add(selectionRing)

      // Invisible raycast hitbox
      const hitMesh = new THREE.Mesh(this.geoHit, this.matHit)
      hitMesh.position.set(0, 0.92, 0.08)
      hitMesh.userData.workerKey = worker.key
      root.add(hitMesh)

      this.workersGroup.add(root)
      this.workerRigs.push({
        worker,
        root,
        avatarRoot,
        charGroup,
        headGroup,
        leftEye,
        rightEye,
        leftArmPivot,
        rightArmPivot,
        leftForearmPivot,
        rightForearmPivot,
        leftHipPivot: leftLeg.hipPivot,
        rightHipPivot: rightLeg.hipPivot,
        leftKneePivot: leftLeg.kneePivot,
        rightKneePivot: rightLeg.kneePivot,
        coffeeMugInHand,
        walkShadow,
        homeAvatarPos,
        homeAvatarYaw,
        diamondMesh,
        diamondRing,
        statusHalo,
        hoverRing,
        selectionRing,
        hitMesh,
        avatarHitMesh,
        anchorLocal: new THREE.Vector3(
          charX,
          isCommander ? (worker.status === 'approval' ? 2.22 : 1.98) : worker.status === 'approval' ? 1.88 : 1.54,
          0.2,
        ),
        avatarAnchorY: isCommander ? 1.98 : 1.66,
      })
    }
  }

  private buildLinks(links: WorldLink[], hubRoomIds: Set<string>) {
    const isNearHub = (pt: { x: number; z: number }) =>
      hubRoomIds.size > 0 && Math.hypot(pt.x, pt.z) < 3.6
    for (const link of links) {
      const startY = isNearHub(link.from) ? 1.55 : 1.24
      const endY = isNearHub(link.to) ? 1.55 : 1.32
      const start = new THREE.Vector3(link.from.x, startY, link.from.z)
      const end = new THREE.Vector3(link.to.x, endY, link.to.z)
      const mid = start.clone().add(end).multiplyScalar(0.5)
      const dist = start.distanceTo(end)
      mid.y += Math.min(4.2, 1.3 + dist * 0.18)

      const curve = new THREE.QuadraticBezierCurve3(start, mid, end)
      const tubeGeo = new THREE.TubeGeometry(curve, 32, 0.012, 8, false)
      const tubeMat = new THREE.MeshBasicMaterial({
        color: link.color,
        transparent: true,
        opacity: 0.34,
        depthWrite: false,
      })
      const tube = new THREE.Mesh(tubeGeo, tubeMat)
      this.linksGroup.add(tube)

      const pulseMat = new THREE.MeshBasicMaterial({ color: link.color })
      const pulseA = new THREE.Mesh(this.geoLinkPulse, pulseMat)
      const pulseB = new THREE.Mesh(this.geoLinkPulse, pulseMat)
      pulseB.scale.setScalar(0.68)
      this.linksGroup.add(pulseA, pulseB)
      this.linkRigs.push({ link, curve, particles: [pulseA, pulseB] })
    }
  }

  private syncSelectionAndHoverRings() {
    for (const rig of this.workerRigs) {
      const isSelected = rig.worker.key === this.selectedKey
      const isDropTarget = rig.worker.key === this.dropTargetKey
      rig.selectionRing.visible = isSelected || isDropTarget
      rig.hoverRing.visible =
        rig.worker.key === this.hoveredKey && !isSelected && !isDropTarget
    }
  }

  public previewDropWorkerAtClientPoint(clientX: number, clientY: number): WorldWorker | null {
    this.updatePointerNdc({ clientX, clientY })
    const hitKey = this.pickWorkerKey()
    if (hitKey !== this.dropTargetKey) {
      this.dropTargetKey = hitKey
      this.syncSelectionAndHoverRings()
    }
    if (!hitKey) return null
    return this.workerRigs.find((r) => r.worker.key === hitKey)?.worker ?? null
  }

  public clearDropPreview() {
    if (this.dropTargetKey === null) return
    this.dropTargetKey = null
    this.syncSelectionAndHoverRings()
  }

  public celebrateWorker(key: string, colorHex = 0xfbbf24) {
    const rig = this.workerRigs.find((r) => r.worker.key === key)
    if (!rig) return
    this.sparkleRig.trigger(rig.worker.x, 1.55, rig.worker.z, colorHex)
    this.floorRippleRig.trigger(rig.worker.x, 0.06, rig.worker.z, colorHex, 2.6)
    this.behavior.triggerWorkerWave(key, 1.8)
  }

  public focusBonsai() {
    const spot = this.socialHandles?.bonsaiPos
    if (!spot) return
    this.startFly(
      new THREE.Vector3(spot.x - 1.5, 3.1, spot.z + 3.6),
      new THREE.Vector3(spot.x, 1.15, spot.z - 0.65),
      640,
    )
  }

  public focusRack(rackId: string) {
    const rack = this.lastSnapshot?.racks.find((r) => r.id === rackId)
    if (!rack) return
    this.floorRippleRig.trigger(rack.x, 0.04, rack.z, rack.online ? 0x10b981 : 0x64748b, 2.2)
    this.startFly(
      new THREE.Vector3(rack.x + (rack.x >= 0 ? -1.4 : 1.4), 2.75, rack.z + 4.1),
      new THREE.Vector3(rack.x, 1.15, rack.z),
      600,
    )
  }

  public setBossMode(enabled: boolean) {
    this.behavior.setBossActive(enabled)
    if (this.bossAvatarRig) {
      const pose = this.behavior.getBossPose()
      this.bossAvatarRig.root.visible = enabled
      this.bossAvatarRig.root.position.set(pose.x, 0.01, pose.z)
      this.bossAvatarRig.root.rotation.y = pose.yaw
    }
    if (enabled) {
      if (this.autoCruise) {
        this.autoCruise = false
        this.controls.autoRotate = false
        this.callbacks.onDirectorChange?.(false)
      }
      const pose = this.behavior.getBossPose()
      this.floorRippleRig.trigger(pose.x, 0.04, pose.z, 0xd9a441, 2.4)
      this.startFly(
        new THREE.Vector3(pose.x + 1.8, 5.2, pose.z + 6.8),
        new THREE.Vector3(pose.x, 0.9, pose.z - 0.8),
        620,
      )
    } else {
      if (this.lastBossNearbySig) {
        this.lastBossNearbySig = ''
        this.callbacks.onBossNearbyChange?.(null)
      }
    }
    this.scheduleFrame()
  }

  public toggleHuddle(): { active: boolean; gathered: number } {
    const next = !this.behavior.isHuddleActive()
    return this.setHuddleMode(next)
  }

  public setHuddleMode(active: boolean): { active: boolean; gathered: number } {
    const workers = this.lastSnapshot?.workers ?? []
    const gathered = this.behavior.setHuddleActive(active, workers, this.selectedKey)
    const hub = workers.find((w) => w.isHubCommander)
    const hx = hub?.x ?? 0
    const hz = hub?.z ?? 0
    if (active) {
      this.floorRippleRig.trigger(hx, 0.44, hz, 0xfbbf24, 15)
      this.sparkleRig.trigger(hx, 1.85, hz, 0xfbbf24)
      if (hub) this.behavior.triggerWorkerWave(hub.key, 2.2)
      this.startFly(
        new THREE.Vector3(hx, 7.6, hz + 10.8),
        new THREE.Vector3(hx, 1.0, hz + 1.2),
        680,
      )
    }
    this.callbacks.onBellRing?.(active, gathered)
    this.scheduleFrame()
    return { active, gathered }
  }

  public setSelectedWorker(key: string | null) {
    this.selectedKey = key
    if (key) {
      this.behavior.triggerWorkerWave(key, 1.5)
    }
    this.syncSelectionAndHoverRings()
  }

  public focusWorker(key: string) {
    const rig = this.workerRigs.find((item) => item.worker.key === key)
    if (!rig) return
    const target = new THREE.Vector3(rig.worker.x, 0.92, rig.worker.z)
    const pos = new THREE.Vector3(rig.worker.x + 2.25, 3.65, rig.worker.z + 4.4)
    this.startFly(pos, target, 550)
  }

  public focusCoffeeBar() {
    const spot = this.socialHandles?.coffeeBarPos
    if (!spot) return
    this.startFly(
      new THREE.Vector3(spot.x + 1.8, 3.4, spot.z + 3.8),
      new THREE.Vector3(spot.x, 0.9, spot.z - 0.5),
      680,
    )
  }

  public focusPet() {
    const pose = this.behavior.getCatPose()
    this.startFly(
      new THREE.Vector3(pose.x + 1.6, 2.35, pose.z + 3.0),
      new THREE.Vector3(pose.x, 0.35, pose.z),
      620,
    )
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

  public focusWallScreen() {
    if (!this.wallScreenMesh.visible) return
    const target = this.wallScreenMesh.position.clone()
    const dist = this.camera.aspect < 1.1 ? 6.4 : 4.45
    const pos = new THREE.Vector3(target.x, target.y + 0.14, target.z + dist)
    this.startFly(pos, target, 620)
  }

  public resetOverview() {
    const bounds = this.lastBounds ?? (this.lastSnapshot ? computeWorldBounds(this.lastSnapshot) : null)
    if (bounds) {
      const { pos, target } = this.computeOverviewFraming(bounds)
      this.startFly(pos, target, 620)
    } else {
      this.startFly(FALLBACK_OVERVIEW_POS.clone(), FALLBACK_OVERVIEW_TARGET.clone(), 620)
    }
    this.overviewActive = true
  }

  public zoomBy(factor: number) {
    this.overviewActive = false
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
    this.controls.autoRotateSpeed = 0.28
    this.lastUserInteractionAt = performance.now()
    if (enabled) {
      this.behavior.resetDirectorTimer()
      const firstShot = this.behavior.pollDirectorShot(0, this.lastSnapshot, true)
      if (firstShot) this.executeDirectorShot(firstShot)
    }
    this.scheduleFrame()
  }

  private executeDirectorShot(shot: ReturnType<WorldBehaviorController['pollDirectorShot']>) {
    if (!shot) return
    if (shot.kind === 'worker') {
      if (shot.priority === 'hub') {
        this.focusHub()
      } else {
        this.focusWorker(shot.key)
      }
    } else if (shot.kind === 'wallscreen') {
      this.focusWallScreen()
    } else if (shot.kind === 'coffee') {
      this.focusCoffeeBar()
    } else if (shot.kind === 'pet') {
      this.focusPet()
    } else {
      this.resetOverview()
    }
  }

  public getCameraState(): SavedWorldCameraState {
    return {
      pos: [this.camera.position.x, this.camera.position.y, this.camera.position.z],
      target: [this.controls.target.x, this.controls.target.y, this.controls.target.z],
      overviewActive: this.overviewActive,
      mode: this.lastModeFramed,
    }
  }

  public restoreCameraState(state: SavedWorldCameraState) {
    this.flyAnim = null
    this.camera.position.set(state.pos[0], state.pos[1], state.pos[2])
    this.controls.target.set(state.target[0], state.target[1], state.target[2])
    this.overviewActive = state.overviewActive
    if (state.mode !== null) {
      this.lastModeFramed = state.mode
    }
    this.controls.update()
    this.projectWorkers()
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
    this.overviewActive = false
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
    if (this.overviewActive && this.lastBounds) this.snapToOverview(this.lastBounds)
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
    const hitBell = this.pickCommandBell()
    const hitKey = hitBell ? null : this.pickWorkerKey()
    const hitPet = !hitBell && !hitKey && this.pickRoboCat()
    const hitRack = !hitBell && !hitKey && !hitPet ? this.pickRackId() : null
    const hitAlcove = !hitBell && !hitKey && !hitPet && !hitRack ? this.pickSocialAlcove() : null
    const hitWall = !hitBell && !hitKey && !hitPet && !hitRack && !hitAlcove && this.pickWallScreen()
    if (hitWall !== this.wallScreenHovered) {
      this.wallScreenHovered = hitWall
      if (this.lastSnapshot) this.refreshWallScreen(this.lastSnapshot)
    }
    if (hitKey !== this.hoveredKey) {
      this.hoveredKey = hitKey
      this.syncSelectionAndHoverRings()
      this.callbacks.onHoverWorker?.(hitKey)
    }
    this.renderer.domElement.style.cursor =
      hitBell || hitKey || hitWall || hitPet || hitRack || hitAlcove
        ? 'pointer'
        : this.behavior.isBossActive()
          ? 'crosshair'
          : 'grab'
  }

  private onPointerUp = (event: PointerEvent) => {
    this.controls.mouseButtons.LEFT = THREE.MOUSE.PAN
    if (event.button !== 0 || !this.pointerDownPos) return
    const dx = event.clientX - this.pointerDownPos.x
    const dy = event.clientY - this.pointerDownPos.y
    this.pointerDownPos = null
    if (Math.hypot(dx, dy) > 6) return

    this.updatePointerNdc(event)
    if (this.pickCommandBell()) {
      this.toggleHuddle()
      return
    }
    const hitKey = this.pickWorkerKey()
    if (hitKey) {
      this.setSelectedWorker(hitKey)
      this.focusWorker(hitKey)
      this.callbacks.onSelectWorker?.(hitKey)
    } else if (this.pickRoboCat()) {
      this.behavior.triggerPetHop()
      const pose = this.behavior.getCatPose()
      this.sparkleRig.trigger(pose.x, 0.55, pose.z, 0xfbbf24)
      const replies = [
        '喵~ 巡逻一切正常，所有智能体都在认真守岗！',
        '咪呜✨ 摸摸头收到！继续去咖啡角巡视啦~',
        '嘀嘀喵！今天也要和傻妞一起把任务推进到底哦！',
      ]
      const msg = replies[this.petClickCount % replies.length]
      this.petClickCount += 1
      this.callbacks.onPetInteract?.('robo-cat', msg)
    } else {
      const rackId = this.pickRackId()
      if (rackId) {
        const rack = this.lastSnapshot?.racks.find((r) => r.id === rackId)
        if (rack) {
          this.setSelectedWorker(null)
          this.callbacks.onSelectWorker?.(null)
          this.focusRack(rack.id)
          this.callbacks.onSelectRack?.(rack)
          return
        }
      }
      const alcove = this.pickSocialAlcove()
      if (alcove === 'evolution-bonsai') {
        this.setSelectedWorker(null)
        this.callbacks.onSelectWorker?.(null)
        this.focusBonsai()
        const spot = this.socialHandles?.bonsaiPos
        if (spot) this.sparkleRig.trigger(spot.x, 1.8, spot.z - 0.96, 0xfbbf24)
        this.callbacks.onSelectBonsai?.()
        return
      }
      if (alcove === 'coffee-bar') {
        this.focusCoffeeBar()
        this.callbacks.onPetInteract?.('coffee-bar', '☕ 手冲耶加雪菲已萃好，待命智能体会轮流来小憩！')
        return
      }
      if (this.pickWallScreen()) {
        this.setSelectedWorker(null)
        this.callbacks.onSelectWorker?.(null)
        this.focusWallScreen()
        this.callbacks.onSelectWallScreen?.()
        return
      }
      // In Boss Patrol mode, clicking open floor sends the Boss Avatar walking straight there!
      if (this.behavior.isBossActive()) {
        const pt = this.pickFloorPoint()
        if (pt) {
          this.behavior.setBossMoveTarget(pt.x, pt.z)
          this.floorRippleRig.trigger(pt.x, 0.03, pt.z, 0xd9a441, 1.9)
          this.scheduleFrame()
          return
        }
      }
      this.setSelectedWorker(null)
      this.callbacks.onSelectWorker?.(null)
    }
  }

  private onDoubleClick = (event: MouseEvent) => {
    this.updatePointerNdc(event)
    const hitKey = this.pickWorkerKey()
    if (!hitKey && !this.pickWallScreen()) {
      this.resetOverview()
    }
  }

  private onKeyDown = (event: KeyboardEvent) => {
    if (isEditableFocused()) return
    const key = event.key.toLowerCase()
    if (
      key === 'w' ||
      key === 'a' ||
      key === 's' ||
      key === 'd' ||
      key === 'q' ||
      key === 'e' ||
      key === 'arrowup' ||
      key === 'arrowdown' ||
      key === 'arrowleft' ||
      key === 'arrowright'
    ) {
      this.overviewActive = false
      this.keysPressed.add(key)
      this.lastUserInteractionAt = performance.now()
      this.flyAnim = null
    }
  }

  private onKeyUp = (event: KeyboardEvent) => {
    this.keysPressed.delete(event.key.toLowerCase())
  }

  private onWindowPointerUp = () => {
    this.controls.mouseButtons.LEFT = THREE.MOUSE.PAN
    this.pointerDownPos = null
  }

  private onWindowBlur = () => {
    this.keysPressed.clear()
    this.controls.mouseButtons.LEFT = THREE.MOUSE.PAN
    this.pointerDownPos = null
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
    window.addEventListener('pointerup', this.onWindowPointerUp)
    window.addEventListener('blur', this.onWindowBlur)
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
    const targets: THREE.Object3D[] = []
    for (const rig of this.workerRigs) {
      targets.push(rig.hitMesh, rig.avatarHitMesh)
    }
    const hits = this.raycaster.intersectObjects(targets, false)
    if (hits.length === 0) return null
    const key = hits[0].object.userData.workerKey
    return typeof key === 'string' ? key : null
  }

  private pickRoboCat(): boolean {
    if (!this.roboCatRig) return false
    this.raycaster.setFromCamera(this.pointerNdc, this.camera)
    return this.raycaster.intersectObject(this.roboCatRig.hitMesh, false).length > 0
  }

  private pickCommandBell(): boolean {
    if (this.bellHitMeshes.length === 0) return false
    this.raycaster.setFromCamera(this.pointerNdc, this.camera)
    return this.raycaster.intersectObjects(this.bellHitMeshes, false).length > 0
  }

  private pickRackId(): string | null {
    if (this.rackHitMeshes.length === 0) return null
    this.raycaster.setFromCamera(this.pointerNdc, this.camera)
    const hits = this.raycaster.intersectObjects(this.rackHitMeshes, false)
    if (hits.length === 0) return null
    const id = hits[0].object.userData.rackId
    return typeof id === 'string' ? id : null
  }

  private pickSocialAlcove(): 'evolution-bonsai' | 'coffee-bar' | null {
    if (!this.socialHandles) return null
    this.raycaster.setFromCamera(this.pointerNdc, this.camera)
    const hits = this.raycaster.intersectObjects(
      [this.socialHandles.bonsaiHitMesh, this.socialHandles.coffeeHitMesh],
      false,
    )
    if (hits.length === 0) return null
    const kind = hits[0].object.userData.interactiveKind
    return kind === 'evolution-bonsai' || kind === 'coffee-bar' ? kind : null
  }

  private pickFloorPoint(): THREE.Vector3 | null {
    this.raycaster.setFromCamera(this.pointerNdc, this.camera)
    const plane = new THREE.Plane(new THREE.Vector3(0, 1, 0), 0)
    const hit = new THREE.Vector3()
    return this.raycaster.ray.intersectPlane(plane, hit) ? hit : null
  }

  private pickWallScreen(): boolean {
    if (!this.wallScreenMesh.visible) return false
    this.raycaster.setFromCamera(this.pointerNdc, this.camera)
    return this.raycaster.intersectObject(this.wallScreenMesh, false).length > 0
  }

  private applyKeyboardNavigation(dt: number) {
    if (this.keysPressed.size === 0 || isEditableFocused()) return
    const up = new THREE.Vector3(0, 1, 0)
    // In Boss Patrol mode, WASD/Arrows steer the Boss Avatar cleanly while Q/E orbits
    if (!this.behavior.isBossActive()) {
      const moveSpeed = 12 * dt
      const forward = new THREE.Vector3()
      this.camera.getWorldDirection(forward)
      forward.y = 0
      if (forward.lengthSq() > 1e-6) forward.normalize()
      const right = new THREE.Vector3().crossVectors(forward, up).normalize()

      const delta = new THREE.Vector3()
      if (this.keysPressed.has('w') || this.keysPressed.has('arrowup')) {
        delta.addScaledVector(forward, moveSpeed)
      }
      if (this.keysPressed.has('s') || this.keysPressed.has('arrowdown')) {
        delta.addScaledVector(forward, -moveSpeed)
      }
      if (this.keysPressed.has('d') || this.keysPressed.has('arrowright')) {
        delta.addScaledVector(right, moveSpeed)
      }
      if (this.keysPressed.has('a') || this.keysPressed.has('arrowleft')) {
        delta.addScaledVector(right, -moveSpeed)
      }
      if (delta.lengthSq() > 0) {
        this.camera.position.add(delta)
        this.controls.target.add(delta)
      }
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
        const pose = this.behavior.getPose(rig.worker.key)
        const roaming = Boolean(pose && pose.mode !== 'seated')
        if (roaming) {
          this.projVec.set(0, rig.avatarAnchorY, 0).applyMatrix4(rig.avatarRoot.matrixWorld)
        } else {
          this.projVec.copy(rig.anchorLocal).applyMatrix4(rig.root.matrixWorld)
        }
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
          roaming,
          moodEmoji: pose?.moodEmoji || undefined,
          moodLabel: pose?.moodLabel || undefined,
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
      this.theme.hasRain ||
      this.linkRigs.length > 0 ||
      now - this.lastUserInteractionAt < 1200

    const minIntervalMs = activeMotion ? 16 : 32
    if (this.lastRenderTs > 0 && now - this.lastRenderTs < minIntervalMs) {
      this.scheduleFrame()
      return
    }
    const dt = Math.min(0.1, this.lastFrameTs > 0 ? (now - this.lastFrameTs) / 1000 : 0.016)
    this.lastFrameTs = now
    this.lastRenderTs = now
    this.simTime += dt

    if (this.autoCruise && !this.flyAnim) {
      const nextShot = this.behavior.pollDirectorShot(dt, this.lastSnapshot)
      if (nextShot) this.executeDirectorShot(nextShot)
    }

    if (this.flyAnim) {
      const u = Math.min(1, (now - this.flyAnim.startedAt) / this.flyAnim.durationMs)
      const eased = easeInOutCubic(u)
      this.camera.position.lerpVectors(this.flyAnim.startPos, this.flyAnim.endPos, eased)
      this.controls.target.lerpVectors(this.flyAnim.startTarget, this.flyAnim.endTarget, eased)
      if (u >= 1) this.flyAnim = null
    }

    this.applyKeyboardNavigation(dt)
    this.controls.update()

    if (this.lastSnapshot) {
      this.behavior.step(dt, this.lastSnapshot.workers, this.selectedKey)

      if (this.behavior.isBossActive() && this.bossAvatarRig) {
        const prevX = this.behavior.getBossPose().x
        const prevZ = this.behavior.getBossPose().z
        let fwdInput = 0
        let rightInput = 0
        if (!isEditableFocused()) {
          if (this.keysPressed.has('w') || this.keysPressed.has('arrowup')) fwdInput += 1
          if (this.keysPressed.has('s') || this.keysPressed.has('arrowdown')) fwdInput -= 1
          if (this.keysPressed.has('d') || this.keysPressed.has('arrowright')) rightInput += 1
          if (this.keysPressed.has('a') || this.keysPressed.has('arrowleft')) rightInput -= 1
        }
        // Convert camera-relative input into world (right, forward) vector
        const camForward = new THREE.Vector3()
        this.camera.getWorldDirection(camForward)
        camForward.y = 0
        if (camForward.lengthSq() > 1e-6) camForward.normalize()
        const camRight = new THREE.Vector3()
          .crossVectors(camForward, new THREE.Vector3(0, 1, 0))
          .normalize()
        const worldDx = camForward.x * fwdInput + camRight.x * rightInput
        const worldDz = camForward.z * fwdInput + camRight.z * rightInput

        const nearby = this.behavior.stepBoss(
          dt,
          { forward: worldDz, right: worldDx },
          this.lastSnapshot.workers,
        )
        const boss = this.behavior.getBossPose()
        this.bossAvatarRig.root.visible = true
        this.bossAvatarRig.root.position.set(boss.x, 0.01, boss.z)
        this.bossAvatarRig.root.rotation.y = boss.yaw
        if (boss.moving) {
          const swing = Math.sin(boss.stridePhase)
          this.bossAvatarRig.charGroup.position.y = 0.63 + Math.abs(swing) * 0.028
          this.bossAvatarRig.leftLegPivot.rotation.x = swing * 0.48
          this.bossAvatarRig.rightLegPivot.rotation.x = -swing * 0.48
          this.bossAvatarRig.leftArmPivot.rotation.x = -swing * 0.42
          this.bossAvatarRig.rightArmPivot.rotation.x = swing * 0.42
          // Gently translate camera along with Boss when walking (preserves user's orbit angle)
          const moveDx = boss.x - prevX
          const moveDz = boss.z - prevZ
          if (!this.flyAnim && (Math.abs(moveDx) > 1e-4 || Math.abs(moveDz) > 1e-4)) {
            this.camera.position.x += moveDx
            this.camera.position.z += moveDz
            this.controls.target.x += moveDx
            this.controls.target.z += moveDz
          }
        } else {
          this.bossAvatarRig.charGroup.position.y = 0.63 + Math.sin(this.simTime * 1.8) * 0.005
          this.bossAvatarRig.leftLegPivot.rotation.x *= 0.82
          this.bossAvatarRig.rightLegPivot.rotation.x *= 0.82
          this.bossAvatarRig.leftArmPivot.rotation.x *= 0.82
          this.bossAvatarRig.rightArmPivot.rotation.x *= 0.82
        }
        const ringPulse = 1 + Math.sin(this.simTime * 3.2) * 0.06
        this.bossAvatarRig.beaconRing.scale.set(ringPulse, ringPulse, 1)

        const sig = nearby ? `${nearby.kind}:${nearby.kind === 'worker' ? nearby.key : nearby.name}` : ''
        if (sig !== this.lastBossNearbySig) {
          this.lastBossNearbySig = sig
          this.callbacks.onBossNearbyChange?.(nearby)
        }
      }
    }

    if (hasWorking && now - this.lastWorkingScreenDraw > 250) {
      this.lastWorkingScreenDraw = now
      this.redrawWorkingScreen(this.simTime)
    }

    if (this.hubCommanderHalo) {
      this.hubCommanderHalo.rotation.z = -this.simTime * 0.45
      this.hubCommanderHalo.position.y = 1.68 + Math.sin(this.simTime * 2.0) * 0.025
    }

    // Animate occupational holographic desk props (astrolabe / data crystals)
    for (let i = 0; i < this.animatedDeskProps.length; i += 1) {
      const obj = this.animatedDeskProps[i]
      obj.rotation.y = this.simTime * 0.9 + i
      obj.rotation.x = Math.sin(this.simTime * 0.6 + i) * 0.25
    }

    // Animate coffee bar rising steam wisps & golden Evolution Bonsai leaves
    if (this.socialHandles) {
      for (const puff of this.socialHandles.steamPuffs) {
        const cycle = (this.simTime * 0.45 + puff.phase) % 1
        puff.mesh.position.set(
          puff.baseX + Math.sin(this.simTime * 1.4 + puff.phase) * 0.035,
          puff.baseY + cycle * 0.46,
          puff.baseZ + Math.cos(this.simTime * 1.1 + puff.phase) * 0.025,
        )
        puff.mesh.scale.setScalar(0.55 + cycle * 0.95)
        const mat = puff.mesh.material as THREE.MeshBasicMaterial
        mat.opacity = Math.sin(cycle * Math.PI) * 0.28
      }
      for (const leaf of this.socialHandles.evolutionLeaves) {
        leaf.mesh.rotation.y = this.simTime * 0.75 + leaf.phase
        leaf.mesh.position.y = leaf.baseY + Math.sin(this.simTime * 1.6 + leaf.phase) * 0.018
      }
    }

    // Animate autonomous Robo-Cat companion
    if (this.roboCatRig) {
      const cat = this.behavior.getCatPose()
      this.roboCatRig.root.position.set(cat.x, 0.01, cat.z)
      this.roboCatRig.root.rotation.y = cat.yaw
      this.roboCatRig.bodyGroup.position.y =
        cat.hopHeight + (cat.moving ? Math.abs(Math.sin(cat.stridePhase)) * 0.022 : Math.sin(this.simTime * 2.1) * 0.006)
      this.roboCatRig.headGroup.rotation.z = cat.curiousTilt
      this.roboCatRig.headGroup.rotation.y = cat.moving ? 0 : Math.sin(this.simTime * 1.4) * 0.24
      this.roboCatRig.tailPivot.rotation.z = Math.sin(this.simTime * (cat.hopHeight > 0 ? 14 : 4.2)) * 0.36
      const catBlink = (this.simTime + 0.8) % 4.6 < 0.12 ? 0.14 : 1.15
      this.roboCatRig.leftEye.scale.y = catBlink
      this.roboCatRig.rightEye.scale.y = catBlink
      for (let i = 0; i < this.roboCatRig.legs.length; i += 1) {
        const sign = i === 0 || i === 3 ? 1 : -1
        this.roboCatRig.legs[i].rotation.x = cat.moving ? Math.sin(cat.stridePhase) * 0.42 * sign : 0
      }
    }

    // Animate rain / sunlit dust motes, floor ripples & celebration sparkles
    this.weatherHandle?.update(dt, this.simTime)
    this.sparkleRig.update(dt)
    this.floorRippleRig.update(dt)

    // Animate articulated workers (seated typing / waiting / greeting wave / strolling / blinking)
    for (let idx = 0; idx < this.workerRigs.length; idx += 1) {
      const rig = this.workerRigs[idx]
      const phase = this.simTime + idx * 1.17
      const pose = this.behavior.getPose(rig.worker.key)
      const isRoaming = Boolean(pose && pose.mode !== 'seated')

      // Natural periodic eye blink (staggered per character)
      const blinkCycle = (this.simTime + idx * 1.37) % 4.4
      const eyeScaleY = blinkCycle < 0.11 ? 0.12 : rig.worker.isHubCommander ? 1.28 : 1.0
      rig.leftEye.scale.y = eyeScaleY
      rig.rightEye.scale.y = eyeScaleY

      if (isRoaming && pose) {
        rig.avatarRoot.position.set(pose.x, 0.02, pose.z)
        rig.avatarRoot.rotation.y = pose.yaw
        rig.walkShadow.visible = true
        const walking = pose.mode === 'walking_to' || pose.mode === 'returning'
        rig.coffeeMugInHand.visible = pose.destination === 'coffee' && pose.mode === 'lingering'

        if (walking) {
          const swing = Math.sin(pose.stridePhase)
          rig.charGroup.position.y = 0.63 + Math.abs(swing) * 0.025
          rig.leftHipPivot.rotation.x = swing * 0.44
          rig.rightHipPivot.rotation.x = -swing * 0.44
          rig.leftKneePivot.rotation.x = Math.max(0, -swing) * 0.36
          rig.rightKneePivot.rotation.x = Math.max(0, swing) * 0.36
          rig.leftArmPivot.rotation.set(-swing * 0.38, 0.06, -0.05)
          rig.rightArmPivot.rotation.set(swing * 0.38, -0.06, 0.05)
          rig.leftForearmPivot.rotation.x = -0.32
          rig.rightForearmPivot.rotation.x = -0.32
          rig.headGroup.rotation.set(0, Math.sin(phase * 1.2) * 0.08, 0)
        } else {
          // Cozy standing pose at Coffee Bar / Wall Screen / Evolution Bonsai
          rig.charGroup.position.y = 0.63 + Math.sin(phase * 1.8) * 0.005
          rig.leftHipPivot.rotation.x = 0
          rig.rightHipPivot.rotation.x = 0
          rig.leftKneePivot.rotation.x = 0
          rig.rightKneePivot.rotation.x = 0
          rig.leftArmPivot.rotation.set(-0.1, 0.06, -0.05)
          rig.leftForearmPivot.rotation.x = -0.22
          if (pose.destination === 'coffee') {
            // Holding and sipping warm pour-over coffee
            const sip = Math.max(0, Math.sin(phase * 1.1)) * 0.28
            rig.rightArmPivot.rotation.set(-0.52 - sip * 0.4, -0.18, 0.06)
            rig.rightForearmPivot.rotation.x = -1.15 - sip * 0.35
          } else {
            rig.rightArmPivot.rotation.set(-0.1, -0.06, 0.05)
            rig.rightForearmPivot.rotation.x = -0.22
          }
          rig.headGroup.rotation.set(
            pose.destination === 'wallscreen' ? -0.18 : 0.02,
            Math.sin(phase * 0.9) * 0.22,
            0,
          )
        }
      } else {
        // Seated naturally at desk
        rig.avatarRoot.position.copy(rig.homeAvatarPos)
        rig.avatarRoot.rotation.y = rig.homeAvatarYaw
        rig.walkShadow.visible = false
        rig.coffeeMugInHand.visible = false
        rig.leftHipPivot.rotation.x = -Math.PI / 2
        rig.rightHipPivot.rotation.x = -Math.PI / 2
        rig.leftKneePivot.rotation.x = Math.PI / 2
        rig.rightKneePivot.rotation.x = Math.PI / 2

        const waving = Boolean(pose && pose.waveRemaining > 0)
        if (waving) {
          rig.leftArmPivot.rotation.set(-0.5, 0.14, -0.06)
          rig.leftForearmPivot.rotation.x = -1.2
          rig.rightArmPivot.rotation.set(-2.35, -0.12, 0.25 + Math.sin(this.simTime * 14) * 0.26)
          rig.rightForearmPivot.rotation.x = -0.55 + Math.cos(this.simTime * 14) * 0.22
          rig.headGroup.rotation.set(-0.04, Math.sin(this.simTime * 4) * 0.12, 0.06)
          rig.charGroup.position.y = 0.47
        } else if (rig.worker.status === 'working') {
          rig.leftArmPivot.rotation.set(-0.58 + Math.sin(phase * 4.5) * 0.03, 0.14, -0.06)
          rig.rightArmPivot.rotation.set(-0.58 + Math.cos(phase * 4.5) * 0.03, -0.14, 0.06)
          rig.leftForearmPivot.rotation.x = -1.28 + Math.sin(phase * 13.5) * 0.1
          rig.rightForearmPivot.rotation.x = -1.28 + Math.cos(phase * 13.5) * 0.1
          rig.headGroup.rotation.set(
            -0.06 + Math.sin(phase * 1.8) * 0.04,
            Math.sin(phase * 1.1) * (rig.worker.isHubCommander ? 0.24 : 0.1),
            0,
          )
          rig.charGroup.position.y = 0.465 + Math.sin(phase * 4) * 0.004
        } else if (rig.worker.status === 'approval') {
          rig.leftArmPivot.rotation.set(-0.5, 0.14, -0.06)
          rig.rightArmPivot.rotation.set(-0.62 + Math.sin(phase * 2.0) * 0.04, -0.14, 0.06)
          rig.leftForearmPivot.rotation.x = -1.2
          rig.rightForearmPivot.rotation.x = -1.42 + Math.sin(phase * 2.2) * 0.08
          rig.headGroup.rotation.set(
            -0.02 + Math.sin(phase * 1.6) * 0.04,
            Math.sin(phase * 0.9) * 0.14,
            0,
          )
          if (rig.diamondMesh) {
            const baseY = rig.worker.isHubCommander ? 1.88 : 1.56
            const yBob = baseY + Math.sin(phase * 3.0) * 0.065
            rig.diamondMesh.rotation.y = phase * 1.8
            rig.diamondMesh.position.y = yBob
            if (rig.diamondRing) {
              rig.diamondRing.position.y = yBob
              rig.diamondRing.rotation.x = phase * 1.3
              rig.diamondRing.rotation.y = phase * 0.85
            }
          }
        } else if (rig.worker.status === 'error') {
          rig.leftArmPivot.rotation.set(-0.52, 0.14, -0.06)
          rig.rightArmPivot.rotation.set(-0.52, -0.14, 0.06)
          rig.leftForearmPivot.rotation.x = -1.22
          rig.rightForearmPivot.rotation.x = -1.22
          rig.headGroup.rotation.set(0, 0, Math.sin(phase * 3.8) * 0.04)
          if (rig.statusHalo) {
            const errPulse = 1 + Math.sin(phase * 4.5) * 0.06
            rig.statusHalo.scale.set(errPulse, errPulse, 1)
          }
        } else {
          rig.leftArmPivot.rotation.set(-0.52 + Math.sin(phase * 1.0) * 0.015, 0.14, -0.06)
          rig.rightArmPivot.rotation.set(-0.52 - Math.sin(phase * 1.0) * 0.015, -0.14, 0.06)
          rig.leftForearmPivot.rotation.x = -1.22 + Math.sin(phase * 1.0) * 0.02
          rig.rightForearmPivot.rotation.x = -1.22 - Math.sin(phase * 1.0) * 0.02
          rig.headGroup.rotation.set(
            -0.04 + Math.sin(phase * 0.8) * 0.025,
            Math.sin(phase * 0.35) * 0.12,
            0,
          )
          rig.charGroup.position.y = 0.465 + Math.sin(phase * 1.4) * 0.003
        }
      }

      if (rig.selectionRing.visible) {
        const pulse = 1 + Math.sin(this.simTime * 4) * 0.045
        rig.selectionRing.scale.set(pulse, pulse, 1)
      }
    }

    // Smooth dual-pulse packets along collaboration arcs
    for (let i = 0; i < this.linkRigs.length; i += 1) {
      const rig = this.linkRigs[i]
      const speed = rig.link.kind === 'approval' ? 0.32 : 0.44
      for (let pIdx = 0; pIdx < rig.particles.length; pIdx += 1) {
        const t = (this.simTime * speed + i * 0.19 + pIdx * 0.5) % 1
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
    window.removeEventListener('pointerup', this.onWindowPointerUp)
    window.removeEventListener('blur', this.onWindowBlur)
    window.removeEventListener('keydown', this.onKeyDown)
    window.removeEventListener('keyup', this.onKeyUp)
    document.removeEventListener('visibilitychange', this.onVisibilityChange)

    this.clearSceneGroups()
    this.clearGroupDisposables(this.interior)
    this.clearGroupDisposables(this.sparkleRig.group)
    this.clearGroupDisposables(this.floorRippleRig.group)
    this.contactShadowTex.dispose()

    for (const mat of this.screenMaterials.values()) {
      mat.map?.dispose()
      mat.dispose()
    }
    for (const geo of this.getSharedGeometries()) geo.dispose()
    for (const mat of this.getSharedMaterials()) mat.dispose()
    for (const res of this.disposableResources) res.dispose()

    this.workingScreenTex?.dispose()
    this.wallScreenTex.dispose()
    this.wallScreenMesh.geometry.dispose()
    if (!Array.isArray(this.wallScreenMesh.material)) this.wallScreenMesh.material.dispose()
    this.commanderWingTex?.dispose()
    this.skyTex?.dispose()
    this.floorTex?.dispose()
    this.deskWoodTex?.dispose()
    this.rugWeaveTex?.dispose()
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
