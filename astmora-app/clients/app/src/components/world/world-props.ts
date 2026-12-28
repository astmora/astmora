import * as THREE from 'three'
import { RoundedBoxGeometry } from 'three/examples/jsm/geometries/RoundedBoxGeometry.js'

import type {
  WorldBounds,
  WorldSnapshot,
  WorldWorkerRoleCategory,
} from '@/lib/world-scene-model'
import type { WorldThemeSpec } from '@/lib/world-themes'
import { interiorBounds } from './world-interior.ts'

export type ShaniuEyePair = {
  leftEye: THREE.Mesh
  rightEye: THREE.Mesh
}

export type SocialAlcoveHandles = {
  steamPuffs: Array<{ mesh: THREE.Mesh; baseY: number; phase: number; baseX: number; baseZ: number }>
  evolutionLeaves: Array<{ mesh: THREE.Mesh; baseY: number; phase: number }>
  coffeeBarPos: { x: number; z: number }
  bonsaiPos: { x: number; z: number }
  wallViewPos: { x: number; z: number }
  bonsaiHitMesh: THREE.Mesh
  coffeeHitMesh: THREE.Mesh
}

export type BossAvatarRig = {
  root: THREE.Group
  charGroup: THREE.Group
  headGroup: THREE.Group
  leftArmPivot: THREE.Group
  rightArmPivot: THREE.Group
  leftLegPivot: THREE.Group
  rightLegPivot: THREE.Group
  beaconRing: THREE.Mesh
}

export type FloorRippleRig = {
  group: THREE.Group
  trigger: (x: number, y: number, z: number, colorHex?: number, maxScale?: number) => void
  update: (dt: number) => void
}

export type RoboCatRig = {
  root: THREE.Group
  bodyGroup: THREE.Group
  headGroup: THREE.Group
  tailPivot: THREE.Group
  legs: THREE.Mesh[]
  leftEye: THREE.Mesh
  rightEye: THREE.Mesh
  hitMesh: THREE.Mesh
}

export type WeatherSystemHandle = {
  group: THREE.Group
  update: (dt: number, simTime: number) => void
}

export type SparkleBurstRig = {
  group: THREE.Group
  trigger: (x: number, y: number, z: number, colorHex?: number) => void
  update: (dt: number) => void
}

/** Soft radial Contact AO texture grounding furniture, plants, and characters on the floor. */
export function createContactShadowTexture(): THREE.CanvasTexture {
  const size = 128
  const canvas = document.createElement('canvas')
  canvas.width = size
  canvas.height = size
  const ctx = canvas.getContext('2d')
  if (ctx) {
    const grad = ctx.createRadialGradient(size / 2, size / 2, 6, size / 2, size / 2, size / 2)
    grad.addColorStop(0.0, 'rgba(18, 14, 10, 0.42)')
    grad.addColorStop(0.45, 'rgba(18, 14, 10, 0.22)')
    grad.addColorStop(0.78, 'rgba(18, 14, 10, 0.06)')
    grad.addColorStop(1.0, 'rgba(18, 14, 10, 0.0)')
    ctx.fillStyle = grad
    ctx.fillRect(0, 0, size, size)
  }
  const tex = new THREE.CanvasTexture(canvas)
  tex.colorSpace = THREE.SRGBColorSpace
  return tex
}

export function createContactShadowPlane(
  width: number,
  depth: number,
  tex: THREE.CanvasTexture,
  opacity = 0.72,
): THREE.Mesh {
  const mat = new THREE.MeshBasicMaterial({
    map: tex,
    transparent: true,
    opacity,
    depthWrite: false,
  })
  const mesh = new THREE.Mesh(new THREE.PlaneGeometry(width, depth), mat)
  mesh.rotation.x = -Math.PI / 2
  mesh.position.y = 0.005
  return mesh
}

/**
 * Builds Shaniu's signature Astmora IP head: warm knit cat-ear hoodie shell,
 * glossy dark obsidian screen face, softly glowing warm LED oval eyes, and side ear-cups.
 */
export function buildShaniuIpHead(
  headGroup: THREE.Group,
  goldMat: THREE.Material,
  isLight: boolean,
): ShaniuEyePair {
  const knitMat = new THREE.MeshStandardMaterial({
    color: isLight ? '#e8dfd0' : '#d8cebf',
    roughness: 0.9,
    metalness: 0.02,
  })
  const knitTrimMat = new THREE.MeshStandardMaterial({
    color: isLight ? '#d5c7b2' : '#c0b29e',
    roughness: 0.88,
    metalness: 0.03,
  })
  const innerEarMat = new THREE.MeshStandardMaterial({
    color: '#efc5af',
    emissive: '#d6977a',
    emissiveIntensity: isLight ? 0.08 : 0.22,
    roughness: 0.68,
  })
  const visorMat = new THREE.MeshStandardMaterial({
    color: '#12161f',
    roughness: 0.14,
    metalness: 0.42,
  })
  const eyeMat = new THREE.MeshBasicMaterial({
    color: '#ffe5f0',
    toneMapped: false,
  })
  const cupMat = new THREE.MeshStandardMaterial({
    color: '#b58d7f',
    roughness: 0.34,
    metalness: 0.56,
  })

  // Cozy knitted hood shell
  const hood = new THREE.Mesh(new THREE.SphereGeometry(0.168, 20, 16), knitMat)
  hood.scale.set(1.04, 1.02, 1.02)
  hood.castShadow = true
  headGroup.add(hood)

  // Rolled knit hood rim framing the screen face
  const hoodRim = new THREE.Mesh(new THREE.TorusGeometry(0.132, 0.026, 10, 24), knitTrimMat)
  hoodRim.position.set(0, 0.0, 0.118)
  headGroup.add(hoodRim)

  // Sculpted cat ears on top of the hoodie
  const earGeo = new THREE.ConeGeometry(0.056, 0.112, 6)
  const innerGeo = new THREE.ConeGeometry(0.032, 0.072, 6)
  for (const side of [-1, 1] as const) {
    const earGroup = new THREE.Group()
    earGroup.position.set(side * 0.098, 0.145, 0.01)
    earGroup.rotation.z = -side * 0.28
    earGroup.rotation.x = 0.08
    const outer = new THREE.Mesh(earGeo, knitMat)
    outer.castShadow = true
    const inner = new THREE.Mesh(innerGeo, innerEarMat)
    inner.position.set(0, -0.008, 0.024)
    earGroup.add(outer, inner)
    headGroup.add(earGroup)

    // Subtle rose-metallic headphone ear-cups peeking from hood sides
    const cup = new THREE.Mesh(new THREE.CylinderGeometry(0.044, 0.044, 0.036, 14), cupMat)
    cup.rotation.z = Math.PI / 2
    cup.position.set(side * 0.172, -0.004, 0.008)
    headGroup.add(cup)
  }

  // Glossy dark rounded LED screen visor
  const visor = new THREE.Mesh(new RoundedBoxGeometry(0.21, 0.155, 0.06, 3, 0.042), visorMat)
  visor.position.set(0, -0.002, 0.115)
  headGroup.add(visor)

  // Twin softly glowing oval LED eyes (returned for blinking animation)
  const eyeGeo = new THREE.SphereGeometry(0.021, 10, 8)
  const leftEye = new THREE.Mesh(eyeGeo, eyeMat)
  leftEye.scale.set(0.86, 1.28, 0.4)
  leftEye.position.set(-0.046, 0.002, 0.147)

  const rightEye = new THREE.Mesh(eyeGeo, eyeMat)
  rightEye.scale.set(0.86, 1.28, 0.4)
  rightEye.position.set(0.046, 0.002, 0.147)

  // Delicate brushed-brass miniature crown accent resting between the cat ears
  const crownMini = new THREE.Mesh(new THREE.TorusGeometry(0.048, 0.008, 8, 18), goldMat)
  crownMini.rotation.x = Math.PI / 2
  crownMini.position.set(0, 0.178, 0.015)

  headGroup.add(leftEye, rightEye, crownMini)
  return { leftEye, rightEye }
}

function createTinyDisplayTexture(
  kind: 'code' | 'phone' | 'chart',
  isLight: boolean,
): THREE.CanvasTexture {
  const canvas = document.createElement('canvas')
  canvas.width = 128
  canvas.height = 192
  const ctx = canvas.getContext('2d')
  if (ctx) {
    ctx.fillStyle = isLight ? '#111827' : '#090f1a'
    ctx.fillRect(0, 0, 128, 192)
    if (kind === 'code') {
      ctx.fillStyle = '#1e293b'
      ctx.fillRect(0, 0, 128, 20)
      const colors = ['#38bdf8', '#34d399', '#cbd5e1', '#fbbf24', '#a78bfa']
      for (let i = 0; i < 11; i += 1) {
        const indent = (i % 3) * 12
        ctx.fillStyle = colors[i % colors.length]
        ctx.fillRect(10 + indent, 28 + i * 14, 34 + ((i * 23) % 58), 6)
      }
    } else if (kind === 'phone') {
      ctx.fillStyle = '#0f766e'
      ctx.fillRect(0, 0, 128, 34)
      ctx.fillStyle = '#f8fafc'
      ctx.fillRect(14, 48, 100, 42)
      ctx.fillStyle = '#e2e8f0'
      ctx.fillRect(14, 102, 46, 36)
      ctx.fillRect(68, 102, 46, 36)
      ctx.fillStyle = '#34d399'
      ctx.fillRect(14, 152, 100, 22)
    } else {
      ctx.fillStyle = '#172235'
      ctx.fillRect(0, 0, 128, 22)
      const bars = [44, 78, 62, 106, 92, 124]
      bars.forEach((h, i) => {
        ctx.fillStyle = i % 2 === 0 ? '#38bdf8' : '#34d399'
        ctx.fillRect(12 + i * 18, 170 - h, 12, h)
      })
    }
  }
  const tex = new THREE.CanvasTexture(canvas)
  tex.colorSpace = THREE.SRGBColorSpace
  return tex
}

/**
 * Attaches signature occupational props to a worker's desk so engineering, product,
 * data, media, hub, and general desks each tell a distinct visual story.
 * Returns optional animated meshes (floating astrolabe / data crystal).
 */
export function attachRoleDeskProps(
  root: THREE.Group,
  roleCategory: WorldWorkerRoleCategory,
  isCommander: boolean,
  theme: WorldThemeSpec,
  shared: {
    frameMat: THREE.Material
    goldMat: THREE.Material
    potMat: THREE.Material
    leafMat: THREE.Material
  },
): THREE.Object3D[] {
  const animated: THREE.Object3D[] = []

  if (isCommander || roleCategory === 'hub') {
    // 1. Miniature brushed-brass Command Bell on the outer right wing corner
    const bellGroup = new THREE.Group()
    bellGroup.position.set(isCommander ? 0.92 : 0.66, 0.754, isCommander ? 0.24 : 0.08)
    const bellBase = new THREE.Mesh(
      new THREE.CylinderGeometry(0.056, 0.062, 0.016, 14),
      shared.frameMat,
    )
    bellBase.position.y = 0.008
    const bellDome = new THREE.Mesh(
      new THREE.SphereGeometry(0.048, 14, 10, 0, Math.PI * 2, 0, Math.PI * 0.56),
      shared.goldMat,
    )
    bellDome.position.y = 0.016
    const bellTop = new THREE.Mesh(new THREE.CylinderGeometry(0.01, 0.01, 0.016, 8), shared.goldMat)
    bellTop.position.y = 0.068
    const bellHit = new THREE.Mesh(
      new THREE.CylinderGeometry(0.14, 0.14, 0.22, 10),
      new THREE.MeshBasicMaterial({ visible: false }),
    )
    bellHit.position.y = 0.08
    bellHit.userData.interactiveKind = 'command-bell'
    bellGroup.add(bellBase, bellDome, bellTop, bellHit)
    root.add(bellGroup)

    // 2. Subtle floating golden orbital astrolabe over the left wing desk
    if (isCommander) {
      const astro = new THREE.Group()
      astro.position.set(-1.08, 0.96, 0.18)
      const ringA = new THREE.Mesh(new THREE.TorusGeometry(0.095, 0.007, 8, 24), shared.goldMat)
      const ringB = new THREE.Mesh(new THREE.TorusGeometry(0.07, 0.006, 8, 20), shared.goldMat)
      ringB.rotation.x = Math.PI / 2.2
      const core = new THREE.Mesh(
        new THREE.OctahedronGeometry(0.028, 0),
        new THREE.MeshStandardMaterial({
          color: '#34d399',
          emissive: '#10b981',
          emissiveIntensity: theme.isLight ? 0.45 : 1.0,
          roughness: 0.25,
        }),
      )
      const pedestal = new THREE.Mesh(
        new THREE.CylinderGeometry(0.055, 0.072, 0.022, 14),
        shared.frameMat,
      )
      pedestal.position.set(-1.08, 0.765, 0.18)
      astro.add(ringA, ringB, core)
      root.add(pedestal, astro)
      animated.push(astro)
    }
    return animated
  }

  if (roleCategory === 'engineering') {
    // Secondary vertical portrait code monitor on the right rear corner + desk succulent
    const vMon = new THREE.Group()
    vMon.position.set(0.45, 0.99, -0.3)
    vMon.rotation.y = -0.28
    const vFrame = new THREE.Mesh(new RoundedBoxGeometry(0.29, 0.44, 0.024, 2, 0.008), shared.frameMat)
    vFrame.castShadow = true
    const vScreen = new THREE.Mesh(
      new THREE.PlaneGeometry(0.255, 0.4),
      new THREE.MeshBasicMaterial({ map: createTinyDisplayTexture('code', theme.isLight) }),
    )
    vScreen.position.z = 0.014
    const vStand = new THREE.Mesh(new THREE.CylinderGeometry(0.016, 0.02, 0.22, 8), shared.frameMat)
    vStand.position.set(0, -0.18, -0.016)
    vMon.add(vFrame, vScreen, vStand)
    root.add(vMon)

    // Tiny ceramic succulent pot on left front corner
    const miniPot = new THREE.Mesh(new THREE.CylinderGeometry(0.044, 0.036, 0.068, 10), shared.potMat)
    miniPot.position.set(-0.66, 0.788, -0.22)
    const succ = new THREE.Mesh(new THREE.DodecahedronGeometry(0.045, 0), shared.leafMat)
    succ.position.set(-0.66, 0.835, -0.22)
    root.add(miniPot, succ)
    return animated
  }

  if (roleCategory === 'product') {
    // Angled smartphone test stand with live UI + QA swatch pad
    const phoneStand = new THREE.Group()
    phoneStand.position.set(0.44, 0.754, -0.18)
    phoneStand.rotation.y = -0.35
    const base = new THREE.Mesh(new RoundedBoxGeometry(0.09, 0.012, 0.09, 2, 0.004), shared.frameMat)
    base.position.y = 0.006
    const phoneBody = new THREE.Mesh(new RoundedBoxGeometry(0.095, 0.175, 0.014, 2, 0.006), shared.frameMat)
    phoneBody.position.set(0, 0.1, -0.01)
    phoneBody.rotation.x = -0.24
    const phoneScreen = new THREE.Mesh(
      new THREE.PlaneGeometry(0.082, 0.155),
      new THREE.MeshBasicMaterial({ map: createTinyDisplayTexture('phone', theme.isLight) }),
    )
    phoneScreen.position.set(0, 0.1, -0.001)
    phoneScreen.rotation.x = -0.24
    phoneStand.add(base, phoneBody, phoneScreen)
    root.add(phoneStand)

    // Tiny pastel UI swatch cards stacked on left side
    const swatchColors = ['#f59e0b', '#10b981', '#38bdf8']
    swatchColors.forEach((col, i) => {
      const card = new THREE.Mesh(
        new RoundedBoxGeometry(0.11, 0.008, 0.075, 1, 0.002),
        new THREE.MeshStandardMaterial({ color: col, roughness: 0.65 }),
      )
      card.position.set(-0.64, 0.758 + i * 0.009, -0.22)
      card.rotation.y = 0.18 + i * 0.2
      root.add(card)
    })
    return animated
  }

  if (roleCategory === 'data') {
    // Vertical analytics display + gently spinning translucent data crystal
    const chartMon = new THREE.Group()
    chartMon.position.set(0.44, 0.98, -0.29)
    chartMon.rotation.y = -0.25
    const cFrame = new THREE.Mesh(new RoundedBoxGeometry(0.28, 0.42, 0.024, 2, 0.008), shared.frameMat)
    const cScreen = new THREE.Mesh(
      new THREE.PlaneGeometry(0.245, 0.38),
      new THREE.MeshBasicMaterial({ map: createTinyDisplayTexture('chart', theme.isLight) }),
    )
    cScreen.position.z = 0.014
    const cStand = new THREE.Mesh(new THREE.CylinderGeometry(0.016, 0.02, 0.22, 8), shared.frameMat)
    cStand.position.set(0, -0.17, -0.016)
    chartMon.add(cFrame, cScreen, cStand)
    root.add(chartMon)

    const crystal = new THREE.Mesh(
      new THREE.OctahedronGeometry(0.052, 0),
      new THREE.MeshStandardMaterial({
        color: '#38bdf8',
        emissive: '#0284c7',
        emissiveIntensity: theme.isLight ? 0.35 : 0.9,
        roughness: 0.18,
        metalness: 0.3,
      }),
    )
    crystal.position.set(-0.64, 0.88, -0.2)
    const cPad = new THREE.Mesh(new THREE.CylinderGeometry(0.05, 0.06, 0.016, 12), shared.frameMat)
    cPad.position.set(-0.64, 0.762, -0.2)
    root.add(cPad, crystal)
    animated.push(crystal)
    return animated
  }

  if (roleCategory === 'media') {
    // Miniature studio ring-light on slim tripod + tilted pen tablet
    const ringStand = new THREE.Group()
    ringStand.position.set(0.5, 0.754, -0.24)
    ringStand.rotation.y = -0.45
    const pole = new THREE.Mesh(new THREE.CylinderGeometry(0.01, 0.014, 0.38, 8), shared.frameMat)
    pole.position.y = 0.19
    const ringBase = new THREE.Mesh(new THREE.CylinderGeometry(0.062, 0.072, 0.014, 14), shared.frameMat)
    ringBase.position.y = 0.007
    const halo = new THREE.Mesh(
      new THREE.TorusGeometry(0.095, 0.012, 8, 24),
      new THREE.MeshBasicMaterial({ color: '#fff7e6', toneMapped: false }),
    )
    halo.position.y = 0.44
    ringStand.add(ringBase, pole, halo)
    root.add(ringStand)

    const tablet = new THREE.Mesh(new RoundedBoxGeometry(0.28, 0.014, 0.2, 2, 0.005), shared.frameMat)
    tablet.position.set(-0.56, 0.766, -0.18)
    tablet.rotation.y = 0.24
    tablet.rotation.x = 0.12
    root.add(tablet)
    return animated
  }

  // General / Office desk: neat stack of architectural folders + small desk plant
  const folderColors = ['#8c7662', '#5b7c8d']
  folderColors.forEach((col, i) => {
    const folder = new THREE.Mesh(
      new RoundedBoxGeometry(0.22, 0.018, 0.16, 2, 0.004),
      new THREE.MeshStandardMaterial({ color: col, roughness: 0.78 }),
    )
    folder.position.set(-0.6, 0.763 + i * 0.02, -0.24)
    folder.rotation.y = 0.08 - i * 0.14
    root.add(folder)
  })
  return animated
}

/**
 * Builds two curated architectural social alcoves flanking the rear Mission Control wall:
 *  - Left Alcove: Pour-Over Coffee Bar with rising steam wisps
 *  - Right Alcove: Evolution Bonsai Greenhouse whose golden leaves scale with real evolution stats
 */
export function buildSocialAlcoves(
  group: THREE.Group,
  bounds: WorldBounds,
  snapshot: WorldSnapshot,
  theme: WorldThemeSpec,
  contactShadowTex: THREE.CanvasTexture,
  shared: {
    deskMat: THREE.Material
    goldMat: THREE.Material
    frameMat: THREE.Material
  },
): SocialAlcoveHandles {
  const { x: centerX } = interiorBounds(bounds)
  const hubRoom = snapshot.rooms.find((r) => r.isHub || r.id === 'hub-core')
  const anchorX = hubRoom?.x ?? centerX
  const rackZ = Number((bounds.minRoomBackZ - 3.4).toFixed(3))
  const alcoveZ = rackZ + 0.32
  const leftX = anchorX - 3.85
  const rightX = anchorX + 3.85

  const stoneMat = new THREE.MeshStandardMaterial({
    color: theme.isLight ? '#efe9df' : '#263042',
    roughness: 0.56,
    metalness: 0.06,
  })
  const darkMetalMat = new THREE.MeshStandardMaterial({
    color: theme.isLight ? '#232933' : '#121824',
    roughness: 0.34,
    metalness: 0.62,
  })
  const cupMat = new THREE.MeshStandardMaterial({
    color: '#f8f5ef',
    roughness: 0.28,
    metalness: 0.04,
  })

  // --- LEFT ALCOVE: POUR-OVER COFFEE BAR ---
  const coffeeGroup = new THREE.Group()
  coffeeGroup.position.set(leftX, 0, alcoveZ)
  coffeeGroup.add(createContactShadowPlane(1.95, 1.35, contactShadowTex, theme.isLight ? 0.55 : 0.75))

  const barBody = new THREE.Mesh(new RoundedBoxGeometry(1.52, 0.84, 0.62, 3, 0.024), shared.deskMat)
  barBody.position.y = 0.42
  barBody.castShadow = true
  barBody.receiveShadow = true
  const barTop = new THREE.Mesh(new RoundedBoxGeometry(1.6, 0.045, 0.68, 2, 0.014), stoneMat)
  barTop.position.y = 0.86
  barTop.castShadow = true
  barTop.receiveShadow = true
  const brassTrim = new THREE.Mesh(new THREE.BoxGeometry(1.48, 0.022, 0.018), shared.goldMat)
  brassTrim.position.set(0, 0.76, 0.315)
  coffeeGroup.add(barBody, barTop, brassTrim)

  // Espresso machine
  const machine = new THREE.Mesh(new RoundedBoxGeometry(0.42, 0.38, 0.32, 2, 0.018), darkMetalMat)
  machine.position.set(-0.34, 1.07, -0.04)
  machine.castShadow = true
  const machineAccent = new THREE.Mesh(new THREE.BoxGeometry(0.38, 0.022, 0.012), shared.goldMat)
  machineAccent.position.set(-0.34, 1.2, 0.125)
  const powerLed = new THREE.Mesh(
    new THREE.SphereGeometry(0.014, 8, 8),
    new THREE.MeshBasicMaterial({ color: '#fbbf24', toneMapped: false }),
  )
  powerLed.position.set(-0.2, 1.14, 0.128)
  coffeeGroup.add(machine, machineAccent, powerLed)

  // Glass pour-over carafe + ceramic mugs
  const carafe = new THREE.Mesh(
    new THREE.CylinderGeometry(0.055, 0.082, 0.18, 14),
    new THREE.MeshPhysicalMaterial({
      color: '#5c341d',
      roughness: 0.18,
      metalness: 0.08,
      transparent: true,
      opacity: 0.82,
    }),
  )
  carafe.position.set(0.18, 0.97, 0.02)
  coffeeGroup.add(carafe)

  for (const mx of [0.38, 0.52]) {
    const mug = new THREE.Mesh(new THREE.CylinderGeometry(0.04, 0.036, 0.086, 12), cupMat)
    mug.position.set(mx, 0.925, 0.08)
    coffeeGroup.add(mug)
  }

  // Two sleek minimalist barstools in front of the counter
  for (const sx of [-0.36, 0.36]) {
    const stool = new THREE.Group()
    stool.position.set(sx, 0, 0.58)
    const seat = new THREE.Mesh(new THREE.CylinderGeometry(0.16, 0.15, 0.044, 16), shared.deskMat)
    seat.position.y = 0.58
    seat.castShadow = true
    const stem = new THREE.Mesh(new THREE.CylinderGeometry(0.02, 0.024, 0.56, 10), darkMetalMat)
    stem.position.y = 0.28
    const foot = new THREE.Mesh(new THREE.CylinderGeometry(0.15, 0.16, 0.022, 16), darkMetalMat)
    foot.position.y = 0.011
    stool.add(seat, stem, foot)
    coffeeGroup.add(stool)
  }

  // Rising coffee steam puffs
  const steamPuffs: SocialAlcoveHandles['steamPuffs'] = []
  const steamGeo = new THREE.SphereGeometry(0.036, 8, 6)
  for (let i = 0; i < 4; i += 1) {
    const steamMat = new THREE.MeshBasicMaterial({
      color: theme.isLight ? '#ffffff' : '#e2e8f0',
      transparent: true,
      opacity: 0.28,
      depthWrite: false,
    })
    const puff = new THREE.Mesh(steamGeo, steamMat)
    const baseX = leftX + (i % 2 === 0 ? 0.18 : -0.34)
    const baseZ = alcoveZ + (i % 2 === 0 ? 0.02 : 0.04)
    const baseY = 1.12
    puff.position.set(baseX, baseY, baseZ)
    group.add(puff)
    steamPuffs.push({ mesh: puff, baseY, phase: i * 1.55, baseX, baseZ })
  }
  const coffeeHitMesh = new THREE.Mesh(
    new THREE.BoxGeometry(1.75, 1.35, 1.05),
    new THREE.MeshBasicMaterial({ visible: false }),
  )
  coffeeHitMesh.position.set(0, 0.68, 0.15)
  coffeeHitMesh.userData.interactiveKind = 'coffee-bar'
  coffeeGroup.add(coffeeHitMesh)
  group.add(coffeeGroup)

  // --- RIGHT ALCOVE: EVOLUTION BONSAI GREENHOUSE ---
  const bonsaiGroup = new THREE.Group()
  bonsaiGroup.position.set(rightX, 0, alcoveZ)
  bonsaiGroup.add(createContactShadowPlane(1.7, 1.5, contactShadowTex, theme.isLight ? 0.55 : 0.78))

  const plinth = new THREE.Mesh(new THREE.CylinderGeometry(0.68, 0.74, 0.56, 28), stoneMat)
  plinth.position.y = 0.28
  plinth.castShadow = true
  plinth.receiveShadow = true
  const plinthRing = new THREE.Mesh(new THREE.TorusGeometry(0.69, 0.015, 8, 36), shared.goldMat)
  plinthRing.rotation.x = Math.PI / 2
  plinthRing.position.y = 0.562
  const bowl = new THREE.Mesh(new THREE.CylinderGeometry(0.46, 0.34, 0.18, 20), darkMetalMat)
  bowl.position.y = 0.65
  const soil = new THREE.Mesh(
    new THREE.CylinderGeometry(0.42, 0.42, 0.03, 18),
    new THREE.MeshStandardMaterial({ color: '#3b2d22', roughness: 0.95 }),
  )
  soil.position.y = 0.735
  bonsaiGroup.add(plinth, plinthRing, bowl, soil)

  // Sculpted organic bonsai trunk + 3 sweeping branches
  const barkMat = new THREE.MeshStandardMaterial({ color: '#593e2e', roughness: 0.88 })
  const mainTrunk = new THREE.Mesh(new THREE.CylinderGeometry(0.055, 0.088, 0.78, 10), barkMat)
  mainTrunk.position.set(0, 1.1, 0)
  mainTrunk.rotation.z = 0.12
  mainTrunk.castShadow = true
  const branchL = new THREE.Mesh(new THREE.CylinderGeometry(0.032, 0.048, 0.52, 8), barkMat)
  branchL.position.set(-0.22, 1.42, 0.05)
  branchL.rotation.z = 0.78
  branchL.castShadow = true
  const branchR = new THREE.Mesh(new THREE.CylinderGeometry(0.032, 0.046, 0.54, 8), barkMat)
  branchR.position.set(0.24, 1.38, -0.06)
  branchR.rotation.z = -0.74
  branchR.castShadow = true
  bonsaiGroup.add(mainTrunk, branchL, branchR)

  // Lush jade canopy pads
  const canopyMat = new THREE.MeshStandardMaterial({
    color: theme.plantFoliage,
    roughness: 0.74,
  })
  const canopyPads: Array<[number, number, number, number]> = [
    [0.02, 1.72, 0, 0.34],
    [-0.38, 1.56, 0.06, 0.25],
    [0.4, 1.5, -0.08, 0.26],
    [-0.14, 1.62, -0.18, 0.2],
    [0.18, 1.64, 0.16, 0.2],
  ]
  for (const [cx, cy, cz, cr] of canopyPads) {
    const pad = new THREE.Mesh(new THREE.SphereGeometry(cr, 14, 10), canopyMat)
    pad.scale.set(1.25, 0.58, 1.15)
    pad.position.set(cx, cy, cz)
    pad.castShadow = true
    bonsaiGroup.add(pad)
  }

  // Golden glowing Evolution Leaves (reflect real evolutionCommitted24h + minimum lush baseline)
  const leafCount = Math.min(18, Math.max(7, 7 + (snapshot.telemetry.evolutionCommitted24h || 0) * 2))
  const leafGeo = new THREE.OctahedronGeometry(0.042, 0)
  const leafMat = new THREE.MeshStandardMaterial({
    color: '#fbbf24',
    emissive: '#f59e0b',
    emissiveIntensity: theme.isLight ? 0.55 : 1.15,
    roughness: 0.25,
    metalness: 0.5,
  })
  const evolutionLeaves: SocialAlcoveHandles['evolutionLeaves'] = []
  for (let i = 0; i < leafCount; i += 1) {
    const angle = (i * 2.39996) % (Math.PI * 2) // golden angle phyllotaxis
    const rad = 0.18 + (i % 4) * 0.11
    const lx = Math.cos(angle) * rad
    const lz = Math.sin(angle) * rad * 0.85
    const ly = 1.54 + (i % 3) * 0.16
    const leaf = new THREE.Mesh(leafGeo, leafMat)
    leaf.position.set(lx, ly, lz)
    bonsaiGroup.add(leaf)
    evolutionLeaves.push({ mesh: leaf, baseY: ly, phase: i * 0.72 })
  }

  const bonsaiHitMesh = new THREE.Mesh(
    new THREE.CylinderGeometry(0.85, 0.85, 2.05, 12),
    new THREE.MeshBasicMaterial({ visible: false }),
  )
  bonsaiHitMesh.position.set(0, 1.02, 0)
  bonsaiHitMesh.userData.interactiveKind = 'evolution-bonsai'
  bonsaiGroup.add(bonsaiHitMesh)
  group.add(bonsaiGroup)

  return {
    steamPuffs,
    evolutionLeaves,
    coffeeBarPos: { x: leftX, z: alcoveZ + 0.96 },
    bonsaiPos: { x: rightX, z: alcoveZ + 0.96 },
    wallViewPos: { x: anchorX, z: alcoveZ + 1.35 },
    bonsaiHitMesh,
    coffeeHitMesh,
  }
}

/**
 * Builds the playable Boss Avatar: crisp charcoal tailored blazer, ivory turtleneck,
 * brushed-brass lapel pin, articulated limbs, Contact AO, and a subtle gold floor ring.
 */
export function buildBossAvatar(
  theme: WorldThemeSpec,
  contactShadowTex: THREE.CanvasTexture,
  goldMat: THREE.Material,
): BossAvatarRig {
  const root = new THREE.Group()
  root.visible = false
  root.add(createContactShadowPlane(0.76, 0.76, contactShadowTex, theme.isLight ? 0.52 : 0.75))

  const beaconMat = new THREE.MeshBasicMaterial({
    color: theme.shaniuGold,
    transparent: true,
    opacity: theme.isLight ? 0.72 : 0.88,
    side: THREE.DoubleSide,
    depthWrite: false,
  })
  const beaconRing = new THREE.Mesh(new THREE.RingGeometry(0.36, 0.43, 32), beaconMat)
  beaconRing.rotation.x = -Math.PI / 2
  beaconRing.position.y = 0.015
  root.add(beaconRing)

  const charGroup = new THREE.Group()
  charGroup.position.set(0, 0.63, 0)
  charGroup.scale.setScalar(1.06)

  const blazerMat = new THREE.MeshStandardMaterial({
    color: theme.isLight ? '#1e293b' : '#263448',
    roughness: 0.64,
    metalness: 0.08,
  })
  const sweaterMat = new THREE.MeshStandardMaterial({ color: '#f3ede2', roughness: 0.85 })
  const skinMat = new THREE.MeshStandardMaterial({ color: '#f0c594', roughness: 0.62 })
  const hairMat = new THREE.MeshStandardMaterial({ color: '#1b2029', roughness: 0.76 })
  const pantsMat = new THREE.MeshStandardMaterial({ color: '#151b24', roughness: 0.8 })
  const shoeMat = new THREE.MeshStandardMaterial({ color: '#111419', roughness: 0.45 })

  const torso = new THREE.Mesh(new RoundedBoxGeometry(0.37, 0.42, 0.2, 3, 0.07), blazerMat)
  torso.position.set(0, 0.24, 0)
  torso.castShadow = true
  const shoulders = new THREE.Mesh(new THREE.CapsuleGeometry(0.074, 0.3, 6, 12), blazerMat)
  shoulders.rotation.z = Math.PI / 2
  shoulders.position.set(0, 0.38, 0)
  shoulders.castShadow = true
  const collar = new THREE.Mesh(new THREE.CylinderGeometry(0.082, 0.098, 0.06, 12), sweaterMat)
  collar.position.set(0, 0.45, 0.005)
  const lapelPin = new THREE.Mesh(new THREE.OctahedronGeometry(0.022, 0), goldMat)
  lapelPin.position.set(0.085, 0.34, 0.105)
  const neck = new THREE.Mesh(new THREE.CylinderGeometry(0.044, 0.05, 0.075, 10), skinMat)
  neck.position.set(0, 0.5, 0.01)
  charGroup.add(torso, shoulders, collar, lapelPin, neck)

  const makeArm = (side: -1 | 1) => {
    const pivot = new THREE.Group()
    pivot.position.set(side * 0.215, 0.38, 0.01)
    const arm = new THREE.Mesh(new THREE.CapsuleGeometry(0.042, 0.31, 6, 10), blazerMat)
    arm.position.y = -0.175
    arm.castShadow = true
    const hand = new THREE.Mesh(new THREE.SphereGeometry(0.036, 8, 8), skinMat)
    hand.position.y = -0.37
    pivot.add(arm, hand)
    charGroup.add(pivot)
    return pivot
  }
  const leftArmPivot = makeArm(-1)
  const rightArmPivot = makeArm(1)

  const makeLeg = (side: -1 | 1) => {
    const pivot = new THREE.Group()
    pivot.position.set(side * 0.095, 0.035, 0.01)
    const leg = new THREE.Mesh(new THREE.CapsuleGeometry(0.052, 0.46, 6, 10), pantsMat)
    leg.position.y = -0.26
    leg.castShadow = true
    const shoe = new THREE.Mesh(new RoundedBoxGeometry(0.086, 0.056, 0.175, 2, 0.02), shoeMat)
    shoe.position.set(0, -0.58, 0.04)
    pivot.add(leg, shoe)
    charGroup.add(pivot)
    return pivot
  }
  const leftLegPivot = makeLeg(-1)
  const rightLegPivot = makeLeg(1)

  const headGroup = new THREE.Group()
  headGroup.position.set(0, 0.635, 0.02)
  const head = new THREE.Mesh(new THREE.SphereGeometry(0.135, 16, 14), skinMat)
  head.scale.set(0.95, 1.07, 1.0)
  head.castShadow = true
  const hair = new THREE.Mesh(
    new THREE.SphereGeometry(0.142, 16, 12, 0, Math.PI * 2, 0, Math.PI * 0.62),
    hairMat,
  )
  hair.position.set(0, 0.024, -0.012)
  hair.castShadow = true
  const eyeMat = new THREE.MeshStandardMaterial({ color: 0x111827, roughness: 0.2 })
  for (const sx of [-0.042, 0.042]) {
    const eye = new THREE.Mesh(new THREE.SphereGeometry(0.015, 8, 6), eyeMat)
    eye.position.set(sx, 0.01, 0.124)
    headGroup.add(eye)
  }
  // Signature gold architectural visor glasses for Boss silhouette distinction
  const glassMat = new THREE.MeshStandardMaterial({
    color: theme.shaniuGold,
    roughness: 0.25,
    metalness: 0.78,
  })
  const glasses = new THREE.Mesh(new RoundedBoxGeometry(0.16, 0.036, 0.018, 2, 0.008), glassMat)
  glasses.position.set(0, 0.012, 0.132)
  headGroup.add(head, hair, glasses)
  charGroup.add(headGroup)
  root.add(charGroup)

  return {
    root,
    charGroup,
    headGroup,
    leftArmPivot,
    rightArmPivot,
    leftLegPivot,
    rightLegPivot,
    beaconRing,
  }
}

/** Expanding architectural gold floor ripple (for Boss click-to-walk & Command Bell shockwave). */
export function createFloorRippleRig(): FloorRippleRig {
  const group = new THREE.Group()
  const ripples: Array<{
    mesh: THREE.Mesh
    mat: THREE.MeshBasicMaterial
    life: number
    maxLife: number
    maxScale: number
  }> = []
  const geo = new THREE.RingGeometry(0.32, 0.39, 44)
  for (let i = 0; i < 4; i += 1) {
    const mat = new THREE.MeshBasicMaterial({
      color: 0xd9a441,
      transparent: true,
      opacity: 0,
      side: THREE.DoubleSide,
      depthWrite: false,
    })
    const mesh = new THREE.Mesh(geo, mat)
    mesh.rotation.x = -Math.PI / 2
    mesh.visible = false
    group.add(mesh)
    ripples.push({ mesh, mat, life: 0, maxLife: 1, maxScale: 2 })
  }
  let cursor = 0

  return {
    group,
    trigger: (x: number, y: number, z: number, colorHex = 0xd9a441, maxScale = 2.4) => {
      const r = ripples[cursor % ripples.length]
      cursor += 1
      r.mesh.position.set(x, y, z)
      r.mesh.scale.setScalar(0.35)
      r.mesh.visible = true
      r.mat.color.setHex(colorHex)
      r.mat.opacity = 0.85
      r.maxLife = maxScale > 6 ? 1.25 : 0.65
      r.life = r.maxLife
      r.maxScale = maxScale
    },
    update: (dt: number) => {
      for (const r of ripples) {
        if (r.life <= 0) continue
        r.life = Math.max(0, r.life - dt)
        const progress = 1 - r.life / r.maxLife
        const scale = 0.35 + progress * r.maxScale
        r.mesh.scale.setScalar(scale)
        r.mat.opacity = (1 - progress) * 0.78
        if (r.life <= 0) r.mesh.visible = false
      }
    },
  }
}

/** Builds the autonomous Astmora miniature robot cat companion patrolling the studio corridors. */
export function buildRoboCat(
  theme: WorldThemeSpec,
  contactShadowTex: THREE.CanvasTexture,
  goldMat: THREE.Material,
): RoboCatRig {
  const root = new THREE.Group()
  const bodyGroup = new THREE.Group()
  root.add(bodyGroup)

  root.add(createContactShadowPlane(0.56, 0.64, contactShadowTex, theme.isLight ? 0.48 : 0.7))

  const ceramicMat = new THREE.MeshStandardMaterial({
    color: theme.isLight ? '#f3eee6' : '#dfe5ed',
    roughness: 0.34,
    metalness: 0.08,
  })
  const visorMat = new THREE.MeshStandardMaterial({
    color: '#111622',
    roughness: 0.14,
    metalness: 0.45,
  })
  const eyeMat = new THREE.MeshBasicMaterial({
    color: theme.isLight ? '#34d399' : '#6ee7b7',
    toneMapped: false,
  })
  const pawMat = new THREE.MeshStandardMaterial({
    color: '#2d3748',
    roughness: 0.48,
    metalness: 0.35,
  })

  // Sleek rounded capsule body
  const torso = new THREE.Mesh(new RoundedBoxGeometry(0.24, 0.18, 0.38, 3, 0.075), ceramicMat)
  torso.position.set(0, 0.21, 0)
  torso.castShadow = true
  bodyGroup.add(torso)

  // Brass collar band
  const collar = new THREE.Mesh(new THREE.TorusGeometry(0.095, 0.012, 8, 18), goldMat)
  collar.rotation.x = Math.PI / 2 - 0.35
  collar.position.set(0, 0.27, 0.135)
  bodyGroup.add(collar)

  // Articulated head with dark visor & glowing mint eyes + pointed cat ears
  const headGroup = new THREE.Group()
  headGroup.position.set(0, 0.34, 0.18)

  const skull = new THREE.Mesh(new RoundedBoxGeometry(0.21, 0.175, 0.185, 3, 0.068), ceramicMat)
  skull.castShadow = true
  const faceVisor = new THREE.Mesh(new RoundedBoxGeometry(0.165, 0.105, 0.036, 2, 0.026), visorMat)
  faceVisor.position.set(0, -0.004, 0.082)

  const eyeGeo = new THREE.SphereGeometry(0.018, 8, 8)
  const leftEye = new THREE.Mesh(eyeGeo, eyeMat)
  leftEye.scale.set(0.9, 1.15, 0.4)
  leftEye.position.set(-0.04, 0.002, 0.102)
  const rightEye = new THREE.Mesh(eyeGeo, eyeMat)
  rightEye.scale.set(0.9, 1.15, 0.4)
  rightEye.position.set(0.04, 0.002, 0.102)

  const earGeo = new THREE.ConeGeometry(0.036, 0.078, 5)
  for (const side of [-1, 1] as const) {
    const ear = new THREE.Mesh(earGeo, ceramicMat)
    ear.position.set(side * 0.068, 0.108, 0.004)
    ear.rotation.z = -side * 0.22
    ear.castShadow = true
    headGroup.add(ear)
  }
  headGroup.add(skull, faceVisor, leftEye, rightEye)
  bodyGroup.add(headGroup)

  // Articulated wagging tail
  const tailPivot = new THREE.Group()
  tailPivot.position.set(0, 0.25, -0.18)
  const tailSeg = new THREE.Mesh(new THREE.CapsuleGeometry(0.022, 0.18, 4, 8), ceramicMat)
  tailSeg.position.set(0, 0.1, -0.055)
  tailSeg.rotation.x = -0.52
  const tailTip = new THREE.Mesh(new THREE.SphereGeometry(0.026, 8, 8), goldMat)
  tailTip.position.set(0, 0.19, -0.11)
  tailPivot.add(tailSeg, tailTip)
  bodyGroup.add(tailPivot)

  // 4 articulated trotting legs
  const legGeo = new THREE.CapsuleGeometry(0.026, 0.09, 4, 8)
  const legCoords: Array<[number, number]> = [
    [-0.078, 0.115],
    [0.078, 0.115],
    [-0.078, -0.115],
    [0.078, -0.115],
  ]
  const legs: THREE.Mesh[] = []
  for (const [lx, lz] of legCoords) {
    const leg = new THREE.Mesh(legGeo, pawMat)
    leg.position.set(lx, 0.085, lz)
    leg.castShadow = true
    bodyGroup.add(leg)
    legs.push(leg)
  }

  // Clickable hitbox for petting
  const hitMesh = new THREE.Mesh(
    new THREE.BoxGeometry(0.58, 0.56, 0.68),
    new THREE.MeshBasicMaterial({ visible: false }),
  )
  hitMesh.position.set(0, 0.28, 0.04)
  hitMesh.userData.petKind = 'robo-cat'
  root.add(hitMesh)

  return {
    root,
    bodyGroup,
    headGroup,
    tailPivot,
    legs,
    leftEye,
    rightEye,
    hitMesh,
  }
}

/**
 * Creates atmosphere-driven environmental particles:
 *  - Rainy Midnight (`obsidian`): slanted crisp rain streaks outside the rear panoramic glazing
 *  - Morning / Sunset: gently floating warm sunlit dust motes inside the studio air
 */
export function createWeatherSystem(
  bounds: WorldBounds,
  theme: WorldThemeSpec,
): WeatherSystemHandle | null {
  const inner = interiorBounds(bounds)
  const group = new THREE.Group()

  if (theme.hasRain) {
    const dropCount = 160
    const positions = new Float32Array(dropCount * 6)
    const speeds = new Float32Array(dropCount)
    const spanW = inner.width + 2.4
    const minX = inner.x - spanW / 2
    const minY = 0.2
    const maxY = 5.4

    for (let i = 0; i < dropCount; i += 1) {
      const rx = minX + ((i * 7919) % 1000) / 1000 * spanW
      const ry = minY + ((i * 3571) % 1000) / 1000 * (maxY - minY)
      const rz = inner.back - 0.35 - ((i * 1973) % 1000) / 1000 * 3.4
      speeds[i] = 5.2 + (i % 5) * 0.85
      const base = i * 6
      positions[base] = rx
      positions[base + 1] = ry
      positions[base + 2] = rz
      positions[base + 3] = rx - 0.09
      positions[base + 4] = ry - 0.42
      positions[base + 5] = rz
    }

    const geo = new THREE.BufferGeometry()
    geo.setAttribute('position', new THREE.BufferAttribute(positions, 3))
    const mat = new THREE.LineBasicMaterial({
      color: '#a8ccf0',
      transparent: true,
      opacity: 0.34,
      depthWrite: false,
    })
    const lines = new THREE.LineSegments(geo, mat)
    group.add(lines)

    return {
      group,
      update: (dt: number) => {
        const attr = geo.getAttribute('position') as THREE.BufferAttribute
        const arr = attr.array as Float32Array
        for (let i = 0; i < dropCount; i += 1) {
          const base = i * 6
          const dy = speeds[i] * dt
          const dx = dy * 0.21
          let y = arr[base + 1] - dy
          let x = arr[base] - dx
          if (y < minY) {
            y = maxY + (y - minY)
            x = minX + (((x - minX) % spanW) + spanW) % spanW
          }
          arr[base] = x
          arr[base + 1] = y
          arr[base + 3] = x - 0.09
          arr[base + 4] = y - 0.42
        }
        attr.needsUpdate = true
      },
    }
  }

  if (theme.hasSunMotes) {
    const moteCount = 48
    const positions = new Float32Array(moteCount * 3)
    const bases = new Float32Array(moteCount * 3)
    const phases = new Float32Array(moteCount)
    for (let i = 0; i < moteCount; i += 1) {
      const bx = inner.x + (((i * 6133) % 1000) / 1000 - 0.5) * (inner.width - 1.2)
      const by = 0.8 + (((i * 2971) % 1000) / 1000) * 2.6
      const bz = inner.z + (((i * 4421) % 1000) / 1000 - 0.5) * (inner.depth - 1.2)
      bases[i * 3] = bx
      bases[i * 3 + 1] = by
      bases[i * 3 + 2] = bz
      positions[i * 3] = bx
      positions[i * 3 + 1] = by
      positions[i * 3 + 2] = bz
      phases[i] = i * 0.67
    }
    const geo = new THREE.BufferGeometry()
    geo.setAttribute('position', new THREE.BufferAttribute(positions, 3))
    const mat = new THREE.PointsMaterial({
      color: theme.id === 'sunset' ? '#ffe0a6' : '#fff8e8',
      size: 0.065,
      transparent: true,
      opacity: theme.id === 'sunset' ? 0.55 : 0.42,
      depthWrite: false,
    })
    const points = new THREE.Points(geo, mat)
    group.add(points)

    return {
      group,
      update: (_dt: number, simTime: number) => {
        const attr = geo.getAttribute('position') as THREE.BufferAttribute
        const arr = attr.array as Float32Array
        for (let i = 0; i < moteCount; i += 1) {
          const p = phases[i]
          arr[i * 3] = bases[i * 3] + Math.sin(simTime * 0.35 + p) * 0.28
          arr[i * 3 + 1] = bases[i * 3 + 1] + Math.cos(simTime * 0.42 + p * 1.3) * 0.16
          arr[i * 3 + 2] = bases[i * 3 + 2] + Math.sin(simTime * 0.28 + p * 0.8) * 0.22
        }
        attr.needsUpdate = true
      },
    }
  }

  return null
}

/** Lightweight reusable particle burst for task completions & petting the Robo-Cat. */
export function createSparkleBurstRig(): SparkleBurstRig {
  const group = new THREE.Group()
  const count = 14
  const geo = new THREE.OctahedronGeometry(0.036, 0)
  const particles: Array<{
    mesh: THREE.Mesh
    mat: THREE.MeshBasicMaterial
    vx: number
    vy: number
    vz: number
    life: number
    maxLife: number
  }> = []

  for (let i = 0; i < count; i += 1) {
    const mat = new THREE.MeshBasicMaterial({
      color: 0xfbbf24,
      transparent: true,
      opacity: 0,
      toneMapped: false,
    })
    const mesh = new THREE.Mesh(geo, mat)
    mesh.visible = false
    group.add(mesh)
    particles.push({ mesh, mat, vx: 0, vy: 0, vz: 0, life: 0, maxLife: 1 })
  }

  return {
    group,
    trigger: (x: number, y: number, z: number, colorHex = 0xfbbf24) => {
      for (let i = 0; i < count; i += 1) {
        const p = particles[i]
        const angle = (i / count) * Math.PI * 2 + (i % 3) * 0.18
        const speed = 0.55 + (i % 4) * 0.22
        p.mesh.position.set(x, y, z)
        p.mesh.visible = true
        p.mesh.scale.setScalar(0.85 + (i % 3) * 0.25)
        p.mat.color.setHex(colorHex)
        p.mat.opacity = 1
        p.vx = Math.cos(angle) * speed
        p.vy = 0.95 + (i % 4) * 0.3
        p.vz = Math.sin(angle) * speed
        p.maxLife = 0.85 + (i % 3) * 0.2
        p.life = p.maxLife
      }
    },
    update: (dt: number) => {
      for (const p of particles) {
        if (p.life <= 0) continue
        p.life = Math.max(0, p.life - dt)
        p.vy -= 1.8 * dt
        p.mesh.position.x += p.vx * dt
        p.mesh.position.y += p.vy * dt
        p.mesh.position.z += p.vz * dt
        p.mesh.rotation.y += 4.5 * dt
        const ratio = p.life / p.maxLife
        p.mat.opacity = ratio
        p.mesh.scale.setScalar(Math.max(0.05, ratio))
        if (p.life <= 0) p.mesh.visible = false
      }
    },
  }
}
