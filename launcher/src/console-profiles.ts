import { state } from './state'
import type { Values } from './types'

// Adapted from VODKA 0.9.2's PS5 Pro profile (graphics-presets.ts proDetail):
// the console still launches as Series X; these title settings are what make
// it the PS5 Pro look.
export const PS5_PRO_DETAIL: Readonly<Values> = {
  bvh_quality: 'ultra',
  rt_directional_shadows: 'low',
  rt_lod_light_shadows: 'on',
  rt_dynamic_shadows: 'on',
  global_illumination_quality: 'high',
  reflection_quality: 'ultra',
  full_reflections: 'on',
  mirror_quality: 'high',
  directional_shadow_quality: 'high',
  local_shadow_quality: 'high',
  shadow_soft_shadows: 'high',
  directional_screen_space_shadow_quality: '2',
  lighting_quality: 'high',
  particle_quality: 'high',
  subsurface_scatter_quality: 'high',
  tessellation: 'high',
  texture_quality: 'high',
  volumetrics_quality: 'high',
  water_quality: 'high',
  async_compute_enabled: 'on',
  damage_models_enabled: 'on',
  decal_quality: 'high',
  decoration_resolution_shift: '0',
  deepsurface_quality: 'high',
  fur_display_quality: 'high',
  hair_gpu_memory_budget: 'high',
  hair_simulation_quality: 'high',
  texture_streaming_quality: 'high',
  ped_max_texture_quality: 'ultra',
  ped_prop_max_texture_quality: 'ultra',
  pom_quality: 'high',
  shadow_alpha_shadow_quality: 'high',
  shadow_alpha_tinted_shadows: 'on',
  shadow_grass_shadows: 'high',
  shadow_long_shadows: 'on',
  shadow_particle_shadows: 'on',
  tree_tessellation_enabled: 'off',
  vehicle_max_texture_quality: 'ultra',
  vehicle_hd_count: '2',
  volumetrics_lighting_quality: 'medium',
  volumetrics_raymarch_resolution_unclamped: 'on',
  water_lighting_quality: 'high',
  water_simulation_quality: 'high',
  water_surface_wave_sim_quality: 'high',
  weapon_max_texture_quality: 'high',
  map_msaa: 'on',
  vrs_enabled: 'off',
  timecycle_quality: 'medium',
}

export type ConsoleProfile = 'series-s' | 'series-x' | 'ps5-pro'

export interface ConsoleLaunchEdit {
  console: string
  weatherFix?: boolean
  asyncCompute?: boolean
  rtUltra?: string
}

let lastUndo: { console: string; settings: Values; launch?: { weatherFix: boolean; asyncCompute: boolean; rtUltra: string } } | undefined

/** Effective title setting value, matching render.ts settingValue. */
function currentSetting(key: string): string {
  const pins = state.config?.linux?.pins as Record<string, string | undefined> | undefined
  return pins?.[key] ?? state.pendingSettingWrites[key] ?? state.values[key] ?? 'default'
}

function launchValue(key: 'weatherFix' | 'asyncCompute' | 'rtUltra') {
  const launch = state.config?.launch as unknown as Record<string, unknown> | undefined
  if (key === 'weatherFix') return (launch?.weatherFix as boolean | undefined) ?? false
  if (key === 'asyncCompute') return (launch?.asyncCompute as boolean | undefined) ?? true
  return (launch?.rtUltra as string | undefined) ?? 'off'
}

export function activeConsoleProfile(): ConsoleProfile {
  if (state.config.launch.console !== 'series-x') return 'series-s'
  const entries = Object.entries(PS5_PRO_DETAIL)
  const matches = entries.filter(([key, value]) => currentSetting(key) === value).length
  return matches > entries.length / 2 ? 'ps5-pro' : 'series-x'
}

export function needsMoreVram(id: string): boolean {
  const bytes = state.hardware?.vramBytes
  return id === 'ps5-pro' && bytes != null && bytes > 0 && bytes < 11.5 * 2 ** 30
}

export function consoleProfileEdit(id: string): { launch: ConsoleLaunchEdit; settings: Values } {
  if (id === 'ps5-pro') {
    return { launch: { console: 'series-x' }, settings: { ...PS5_PRO_DETAIL } }
  }
  const was = activeConsoleProfile()
  const settings: Values = {}
  if (was === 'ps5-pro') {
    // Leaving Pro clears only untouched preset values; keep manual tweaks.
    for (const [key, value] of Object.entries(PS5_PRO_DETAIL)) {
      if (currentSetting(key) === value) settings[key] = 'default'
    }
  }
  const launch: ConsoleLaunchEdit = { console: id === 'series-s' ? 'series-s' : 'series-x' }
  return { launch, settings }
}

export function captureConsoleUndo(): void {
  const settings: Values = {}
  for (const key of Object.keys(PS5_PRO_DETAIL)) settings[key] = currentSetting(key)
  lastUndo = {
    console: state.config.launch.console,
    settings,
    launch: {
      weatherFix: launchValue('weatherFix') as boolean,
      asyncCompute: launchValue('asyncCompute') as boolean,
      rtUltra: launchValue('rtUltra') as string,
    },
  }
}

export function consoleUndoAvailable(): boolean {
  return lastUndo !== undefined
}

export function takeConsoleUndo(): { launch: ConsoleLaunchEdit; settings: Values } | undefined {
  const snapshot = lastUndo
  lastUndo = undefined
  if (!snapshot) return undefined
  const settings: Values = {}
  for (const [key, value] of Object.entries(snapshot.settings)) {
    if (currentSetting(key) !== value) settings[key] = value
  }
  const launch: ConsoleLaunchEdit = { console: snapshot.console }
  if (snapshot.launch) {
    if (launchValue('weatherFix') !== snapshot.launch.weatherFix) launch.weatherFix = snapshot.launch.weatherFix
    if (launchValue('asyncCompute') !== snapshot.launch.asyncCompute) launch.asyncCompute = snapshot.launch.asyncCompute
    if (launchValue('rtUltra') !== snapshot.launch.rtUltra) launch.rtUltra = snapshot.launch.rtUltra
  }
  return { launch, settings }
}
