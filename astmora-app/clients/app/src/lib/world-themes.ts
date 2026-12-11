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
    subtitle: '石板广场 · 纯白建筑岛台 · 清晰日光轮廓',
    isLight: true,

    skyTop: '#dbe4f0',
    skyMid: '#e6ebf2',
    skyHorizon: '#dfe4ec',
    skyBottom: '#d6dce4',
    fogColor: '#dfe4ec',
    fogNear: 68,
    fogFar: 155,

    toneMappingExposure: 1.0,
    envIntensity: 0.42,
    bloomStrength: 0,
    bloomRadius: 0,
    bloomThreshold: 1.0,

    hemiSky: '#f8fafc',
    hemiGround: '#b8c2cf',
    hemiIntensity: 0.54,
    keyColor: '#fff9f0',
    keyIntensity: 2.15,
    keyPosition: [18, 28, 16],
    fillColor: '#dbeafe',
    fillIntensity: 0.32,
    fillPosition: [-16, 14, 10],
    rimColor: '#fef3c7',
    rimIntensity: 0.22,
    rimPosition: [-12, 12, -16],
    deskLampEmissive: '#f5c278',

    floorBase: '#d6dce4',
    floorGrainA: 'rgba(100, 116, 139, 0.055)',
    floorGrainB: 'rgba(255, 255, 255, 0.22)',
    floorRoughness: 0.88,
    floorMetalness: 0.02,
    promenadeSlab: '#c3cbd6',
    roomPlinth: '#fafbfc',
    islandOutline: '#94a3b8',
    roomRugBase: '#eef2f6',
    roomParapet: '#f1f5f9',
    hubRiser: '#334155',
    shaniuGold: '#c8963e',
    shaniuBronze: '#9a7432',
    roomAccents: ['#c8963e', '#475569', '#5b7c8d', '#6b7d6e', '#7c6f8c', '#8c7662'],

    rackBody: '#94a3b8',
    rackTrim: '#64748b',

    deskTop: '#c68f56',
    deskMat: '#1e293b',
    deskLeg: '#475569',
    chairFabric: '#334155',
    chairFrame: '#64748b',
    monitorFrame: '#0f172a',
    monitorStand: '#64748b',
    mugColor: '#ffffff',
    potColor: '#b87a5b',
    plantFoliage: '#4c7c5d',
    plantFoliageAlt: '#649474',
    lampMetal: '#9a7432',

    signBg: '#ffffff',
    plaqueSubtleBg: '#f8fafc',
    signBorder: '#94a3b8',
    signTitle: '#0f172a',
    signSub: '#475569',
    idleScreenBg: '#e2e8f0',
    idleScreenAccent: '#64748b',
    idleScreenSub: '#475569',
    workingScreenBg: '#0f172a',
    workingScreenHeader: '#1e293b',
    workingScreenAccent: '#10b981',
    workingScreenBarA: '#94a3b8',
    workingScreenBarB: '#34d399',
  },

  obsidian: {
    id: 'obsidian',
    label: '静谧暗夜',
    subtitle: '深邃夜石地坪 · 清晰浮雕石台 · 暖胡桃木',
    isLight: false,

    skyTop: '#06090f',
    skyMid: '#0b1019',
    skyHorizon: '#101723',
    skyBottom: '#090d14',
    fogColor: '#0b1019',
    fogNear: 68,
    fogFar: 155,

    toneMappingExposure: 1.06,
    envIntensity: 0.48,
    bloomStrength: 0,
    bloomRadius: 0,
    bloomThreshold: 1.0,

    hemiSky: '#cbd5e1',
    hemiGround: '#111827',
    hemiIntensity: 0.48,
    keyColor: '#f8fafc',
    keyIntensity: 1.85,
    keyPosition: [18, 28, 16],
    fillColor: '#94a3b8',
    fillIntensity: 0.4,
    fillPosition: [-16, 14, 10],
    rimColor: '#e2e8f0',
    rimIntensity: 0.35,
    rimPosition: [-12, 12, -16],
    deskLampEmissive: '#f5c278',

    floorBase: '#090d14',
    floorGrainA: 'rgba(255, 255, 255, 0.025)',
    floorGrainB: 'rgba(0, 0, 0, 0.2)',
    floorRoughness: 0.8,
    floorMetalness: 0.06,
    promenadeSlab: '#141b27',
    roomPlinth: '#1e2736',
    islandOutline: '#475569',
    roomRugBase: '#151d2a',
    roomParapet: '#253042',
    hubRiser: '#0f172a',
    shaniuGold: '#eab308',
    shaniuBronze: '#ca8a04',
    roomAccents: ['#eab308', '#64748b', '#5b7c8d', '#6b7d6e', '#7c6f8c', '#8c7662'],

    rackBody: '#283447',
    rackTrim: '#475569',

    deskTop: '#80563a',
    deskMat: '#0f172a',
    deskLeg: '#334155',
    chairFabric: '#293548',
    chairFrame: '#475569',
    monitorFrame: '#0b111c',
    monitorStand: '#475569',
    mugColor: '#e2e8f0',
    potColor: '#785642',
    plantFoliage: '#3d7053',
    plantFoliageAlt: '#4f8a68',
    lampMetal: '#ca8a04',

    signBg: '#161f2d',
    plaqueSubtleBg: '#161f2d',
    signBorder: '#475569',
    signTitle: '#f8fafc',
    signSub: '#94a3b8',
    idleScreenBg: '#1a2333',
    idleScreenAccent: '#64748b',
    idleScreenSub: '#94a3b8',
    workingScreenBg: '#0b141e',
    workingScreenHeader: '#162436',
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
