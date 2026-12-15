export type WorldThemeId = 'studio' | 'obsidian'

export interface WorldThemeSpec {
  id: WorldThemeId
  label: string
  subtitle: string
  isLight: boolean

  // Sky & horizon fog (zero haze over campus)
  skyTop: string
  skyMid: string
  skyHorizon: string
  skyBottom: string
  fogColor: string
  fogNear: number
  fogFar: number

  // Native MSAA & PBR
  toneMappingExposure: number
  envIntensity: number
  bloomStrength: number
  bloomRadius: number
  bloomThreshold: number

  // Lighting rig
  hemiSky: string
  hemiGround: string
  hemiIntensity: number
  keyColor: string
  keyIntensity: number
  keyPosition: [number, number, number]
  fillColor: string
  fillIntensity: number
  fillPosition: [number, number, number]
  rimColor: string
  rimIntensity: number
  rimPosition: [number, number, number]
  deskLampEmissive: string

  // Crisp high-contrast figure-ground architecture
  floorBase: string
  floorGrainA: string
  floorGrainB: string
  floorRoughness: number
  floorMetalness: number
  promenadeSlab: string
  roomPlinth: string
  islandOutline: string
  roomRugBase: string
  roomParapet: string
  hubRiser: string
  shaniuGold: string
  shaniuBronze: string
  roomAccents: readonly string[]

  // Horizon server monoliths
  rackBody: string
  rackTrim: string

  // Furniture & props
  deskTop: string
  deskMat: string
  deskLeg: string
  chairFabric: string
  chairFrame: string
  monitorFrame: string
  monitorStand: string
  mugColor: string
  potColor: string
  plantFoliage: string
  plantFoliageAlt: string
  lampMetal: string

  // Crisp HiDPI plaques & monitor screens
  signBg: string
  plaqueSubtleBg: string
  signBorder: string
  signTitle: string
  signSub: string
  idleScreenBg: string
  idleScreenAccent: string
  idleScreenSub: string
  workingScreenBg: string
  workingScreenHeader: string
  workingScreenAccent: string
  workingScreenBarA: string
  workingScreenBarB: string
}

export const WORLD_THEMES: Record<WorldThemeId, WorldThemeSpec> = {
  studio: {
    id: 'studio',
    label: '白昼沙盘',
    subtitle: '暖橡木展厅 · 自然天光幕墙 · 建筑微缩质感',
    isLight: true,

    skyTop: '#e8e2d8',
    skyMid: '#ebe6de',
    skyHorizon: '#e4ddd2',
    skyBottom: '#dbd3c6',
    fogColor: '#e4ddd2',
    fogNear: 72,
    fogFar: 165,

    toneMappingExposure: 1.04,
    envIntensity: 0.56,
    bloomStrength: 0,
    bloomRadius: 0,
    bloomThreshold: 1.0,

    hemiSky: '#fffbf4',
    hemiGround: '#9c866e',
    hemiIntensity: 0.62,
    keyColor: '#fff4e0',
    keyIntensity: 2.35,
    keyPosition: [18, 28, 16],
    fillColor: '#d5e6f7',
    fillIntensity: 0.44,
    fillPosition: [-16, 15, 10],
    rimColor: '#ffe7c2',
    rimIntensity: 0.3,
    rimPosition: [-12, 13, -16],
    deskLampEmissive: '#f7c982',

    floorBase: '#dfd7ca',
    floorGrainA: 'rgba(116, 98, 78, 0.05)',
    floorGrainB: 'rgba(255, 250, 240, 0.22)',
    floorRoughness: 0.9,
    floorMetalness: 0.02,
    promenadeSlab: '#e7dfd2',
    roomPlinth: '#f2ece1',
    islandOutline: '#c3b59f',
    roomRugBase: '#eae2d4',
    roomParapet: '#e9e1d4',
    hubRiser: '#524033',
    shaniuGold: '#c29446',
    shaniuBronze: '#936c30',
    roomAccents: ['#c29446', '#4c5f6b', '#56756a', '#7c6556', '#675e78', '#866b52'],

    rackBody: '#2b3440',
    rackTrim: '#485464',

    deskTop: '#be8b5b',
    deskMat: '#262b33',
    deskLeg: '#2d333b',
    chairFabric: '#343d48',
    chairFrame: '#7b8591',
    monitorFrame: '#161b22',
    monitorStand: '#6b7480',
    mugColor: '#f5f0e8',
    potColor: '#c9bfb0',
    plantFoliage: '#3d6e52',
    plantFoliageAlt: '#568766',
    lampMetal: '#9c773d',

    signBg: '#f8f4ec',
    plaqueSubtleBg: '#f4efe6',
    signBorder: '#bfb19b',
    signTitle: '#1e242c',
    signSub: '#5c554b',
    idleScreenBg: '#1c2430',
    idleScreenAccent: '#7c8ea6',
    idleScreenSub: '#475569',
    workingScreenBg: '#0d1520',
    workingScreenHeader: '#182436',
    workingScreenAccent: '#10b981',
    workingScreenBarA: '#64748b',
    workingScreenBarB: '#34d399',
  },

  obsidian: {
    id: 'obsidian',
    label: '静谧暗夜',
    subtitle: '夜景天际线幕墙 · 暗胡桃木 · 暖光建筑氛围',
    isLight: false,

    skyTop: '#060a12',
    skyMid: '#0b1220',
    skyHorizon: '#101a2c',
    skyBottom: '#080c14',
    fogColor: '#0b111d',
    fogNear: 70,
    fogFar: 162,

    toneMappingExposure: 1.08,
    envIntensity: 0.46,
    bloomStrength: 0,
    bloomRadius: 0,
    bloomThreshold: 1.0,

    hemiSky: '#8fa9cc',
    hemiGround: '#1a1512',
    hemiIntensity: 0.46,
    keyColor: '#c9ddf7',
    keyIntensity: 1.38,
    keyPosition: [18, 28, 16],
    fillColor: '#6f89b5',
    fillIntensity: 0.36,
    fillPosition: [-16, 14, 10],
    rimColor: '#f5c784',
    rimIntensity: 0.46,
    rimPosition: [-12, 12, -16],
    deskLampEmissive: '#ffcf86',

    floorBase: '#080c14',
    floorGrainA: 'rgba(255, 255, 255, 0.02)',
    floorGrainB: 'rgba(0, 0, 0, 0.24)',
    floorRoughness: 0.82,
    floorMetalness: 0.08,
    promenadeSlab: '#18202e',
    roomPlinth: '#1b2331',
    islandOutline: '#4b596e',
    roomRugBase: '#161e2b',
    roomParapet: '#232d3f',
    hubRiser: '#121824',
    shaniuGold: '#dfb25c',
    shaniuBronze: '#a87d34',
    roomAccents: ['#dfb25c', '#64748b', '#567887', '#627a68', '#786c8a', '#8c725a'],

    rackBody: '#18202c',
    rackTrim: '#344257',

    deskTop: '#764e34',
    deskMat: '#11161f',
    deskLeg: '#252f3d',
    chairFabric: '#252f3e',
    chairFrame: '#4e5d70',
    monitorFrame: '#0b1018',
    monitorStand: '#4b596b',
    mugColor: '#ddd6ca',
    potColor: '#564d46',
    plantFoliage: '#325f48',
    plantFoliageAlt: '#447a5c',
    lampMetal: '#bd9045',

    signBg: '#151d2b',
    plaqueSubtleBg: '#151d2b',
    signBorder: '#475569',
    signTitle: '#f5f2eb',
    signSub: '#9aa7ba',
    idleScreenBg: '#141d2b',
    idleScreenAccent: '#64748b',
    idleScreenSub: '#94a3b8',
    workingScreenBg: '#09121c',
    workingScreenHeader: '#142234',
    workingScreenAccent: '#34d399',
    workingScreenBarA: '#64748b',
    workingScreenBarB: '#6ee7b7',
  },
}

export const WORLD_THEME_LIST: WorldThemeSpec[] = [
  WORLD_THEMES.studio,
  WORLD_THEMES.obsidian,
]

export function isWorldThemeId(value: unknown): value is WorldThemeId {
  return value === 'studio' || value === 'obsidian'
}

export function getWorldTheme(id?: string | null): WorldThemeSpec {
  if (id === 'obsidian' || id === 'cyber') {
    return WORLD_THEMES.obsidian
  }
  return WORLD_THEMES.studio
}
