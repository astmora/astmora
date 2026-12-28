export type WorldThemeId = 'morning' | 'studio' | 'sunset' | 'obsidian'

export type WorldSkyStyle = 'morning' | 'day' | 'sunset' | 'night'

export interface WorldThemeSpec {
  id: WorldThemeId
  label: string
  shortLabel: string
  subtitle: string
  isLight: boolean
  skyStyle: WorldSkyStyle
  hasRain: boolean
  hasSunMotes: boolean
  lampGlowOpacity: number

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
  morning: {
    id: 'morning',
    label: '晨光画室',
    shortLabel: '晨光',
    subtitle: '清透晨雾 · 柔和东向天光 · 微尘光束',
    isLight: true,
    skyStyle: 'morning',
    hasRain: false,
    hasSunMotes: true,
    lampGlowOpacity: 0.08,

    skyTop: '#d7e4ef',
    skyMid: '#e5edf3',
    skyHorizon: '#eef1f0',
    skyBottom: '#e3e6e4',
    fogColor: '#e6eaec',
    fogNear: 74,
    fogFar: 170,

    toneMappingExposure: 1.06,
    envIntensity: 0.62,
    bloomStrength: 0,
    bloomRadius: 0,
    bloomThreshold: 1.0,

    hemiSky: '#f7fbff',
    hemiGround: '#9aa4ad',
    hemiIntensity: 0.72,
    keyColor: '#fff8ea',
    keyIntensity: 2.15,
    keyPosition: [-22, 22, 15],
    fillColor: '#cfe5fa',
    fillIntensity: 0.56,
    fillPosition: [16, 16, 12],
    rimColor: '#e4f0ff',
    rimIntensity: 0.34,
    rimPosition: [10, 14, -18],
    deskLampEmissive: '#f8d79c',

    floorBase: '#dde2e5',
    floorGrainA: 'rgba(92, 108, 124, 0.045)',
    floorGrainB: 'rgba(255, 255, 255, 0.28)',
    floorRoughness: 0.88,
    floorMetalness: 0.02,
    promenadeSlab: '#eef1f2',
    roomPlinth: '#f5f7f8',
    islandOutline: '#bac4cc',
    roomRugBase: '#ebeef0',
    roomParapet: '#e7ebee',
    hubRiser: '#4a5562',
    shaniuGold: '#c99b4a',
    shaniuBronze: '#967032',
    roomAccents: ['#c99b4a', '#4a6b7c', '#4f7a6d', '#746c8a', '#856c58', '#567387'],

    rackBody: '#283340',
    rackTrim: '#48596b',

    deskTop: '#cca177',
    deskMat: '#28303b',
    deskLeg: '#2d3642',
    chairFabric: '#36414f',
    chairFrame: '#84909e',
    monitorFrame: '#171d26',
    monitorStand: '#6f7c8a',
    mugColor: '#f7f8fa',
    potColor: '#d0d5da',
    plantFoliage: '#3a7459',
    plantFoliageAlt: '#538f70',
    lampMetal: '#a68246',

    signBg: '#f9fbfc',
    plaqueSubtleBg: '#f3f6f8',
    signBorder: '#b8c3cc',
    signTitle: '#1c2430',
    signSub: '#556270',
    idleScreenBg: '#1c2633',
    idleScreenAccent: '#829bb8',
    idleScreenSub: '#4c5f75',
    workingScreenBg: '#0d1622',
    workingScreenHeader: '#18273a',
    workingScreenAccent: '#10b981',
    workingScreenBarA: '#64748b',
    workingScreenBarB: '#34d399',
  },

  studio: {
    id: 'studio',
    label: '白昼沙盘',
    shortLabel: '白昼',
    subtitle: '暖橡木展厅 · 自然天光幕墙 · 建筑微缩质感',
    isLight: true,
    skyStyle: 'day',
    hasRain: false,
    hasSunMotes: false,
    lampGlowOpacity: 0.06,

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

  sunset: {
    id: 'sunset',
    label: '黄金日落',
    shortLabel: '日落',
    subtitle: '橘金斜阳长影 · 晚霞天际线 · 暖灯初上',
    isLight: true,
    skyStyle: 'sunset',
    hasRain: false,
    hasSunMotes: true,
    lampGlowOpacity: 0.24,

    skyTop: '#d7a89a',
    skyMid: '#e8bfa3',
    skyHorizon: '#f0cdb0',
    skyBottom: '#dfc0aa',
    fogColor: '#e3c4ad',
    fogNear: 68,
    fogFar: 162,

    toneMappingExposure: 1.05,
    envIntensity: 0.5,
    bloomStrength: 0,
    bloomRadius: 0,
    bloomThreshold: 1.0,

    hemiSky: '#ffe3c4',
    hemiGround: '#7a5948',
    hemiIntensity: 0.58,
    keyColor: '#ffc889',
    keyIntensity: 2.55,
    keyPosition: [28, 13, 10],
    fillColor: '#b7b9df',
    fillIntensity: 0.42,
    fillPosition: [-18, 14, 12],
    rimColor: '#ffad72',
    rimIntensity: 0.48,
    rimPosition: [16, 10, -18],
    deskLampEmissive: '#ffd186',

    floorBase: '#d8beaa',
    floorGrainA: 'rgba(110, 74, 52, 0.06)',
    floorGrainB: 'rgba(255, 232, 206, 0.22)',
    floorRoughness: 0.86,
    floorMetalness: 0.03,
    promenadeSlab: '#e8d4c2',
    roomPlinth: '#efe0d2',
    islandOutline: '#ba9a82',
    roomRugBase: '#e4d1c0',
    roomParapet: '#dfcbb8',
    hubRiser: '#52382c',
    shaniuGold: '#d19843',
    shaniuBronze: '#9e6828',
    roomAccents: ['#d19843', '#5c6678', '#5c7566', '#8a5d54', '#725d7a', '#966b4c'],

    rackBody: '#292e3a',
    rackTrim: '#4c4e5e',

    deskTop: '#b07647',
    deskMat: '#24252d',
    deskLeg: '#2b2c35',
    chairFabric: '#353744',
    chairFrame: '#7d7a84',
    monitorFrame: '#161820',
    monitorStand: '#6b6c78',
    mugColor: '#f6ede4',
    potColor: '#c7b09e',
    plantFoliage: '#3d664a',
    plantFoliageAlt: '#597f5c',
    lampMetal: '#b5843d',

    signBg: '#faf0e6',
    plaqueSubtleBg: '#f4e6d8',
    signBorder: '#c4a48a',
    signTitle: '#241e1c',
    signSub: '#6b5344',
    idleScreenBg: '#1b202e',
    idleScreenAccent: '#9aa0ba',
    idleScreenSub: '#515870',
    workingScreenBg: '#111624',
    workingScreenHeader: '#1e2438',
    workingScreenAccent: '#34d399',
    workingScreenBarA: '#707890',
    workingScreenBarB: '#fbbf24',
  },

  obsidian: {
    id: 'obsidian',
    label: '雨夜港湾',
    shortLabel: '雨夜',
    subtitle: '细雨天际线幕墙 · 暗胡桃木 · 暖灯治愈氛围',
    isLight: false,
    skyStyle: 'night',
    hasRain: true,
    hasSunMotes: false,
    lampGlowOpacity: 0.34,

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
  WORLD_THEMES.morning,
  WORLD_THEMES.studio,
  WORLD_THEMES.sunset,
  WORLD_THEMES.obsidian,
]

export function isWorldThemeId(value: unknown): value is WorldThemeId {
  return value === 'morning' || value === 'studio' || value === 'sunset' || value === 'obsidian'
}

export function resolveAutoWorldTheme(hour: number = new Date().getHours()): WorldThemeId {
  if (hour >= 6 && hour < 10) return 'morning'
  if (hour >= 10 && hour < 17) return 'studio'
  if (hour >= 17 && hour < 20) return 'sunset'
  return 'obsidian'
}

export function getWorldTheme(id?: string | null): WorldThemeSpec {
  if (id === 'morning') return WORLD_THEMES.morning
  if (id === 'sunset') return WORLD_THEMES.sunset
  if (id === 'obsidian' || id === 'cyber') return WORLD_THEMES.obsidian
  return WORLD_THEMES.studio
}
