import {
  advancedEngineFields, advancedOverrideFields, dualsenseFields, gameTabLaunchFields,
  gameTabPathKeys, graphicsTabFields, postfxFields, settingsTabs, upscalingTabFields, worldFields,
} from '../../controls'
import type { Definition, SettingsTab } from '../../types'

export type Section = { id: SettingsTab; label: string; keys: string[] }

export function settingsSections(definitions: Iterable<Definition>, _overrides: readonly string[] = []): Section[] {
  const experimental = [...definitions].filter(def => def.advanced).map(def => def.key)
  const sections: Record<SettingsTab, string[]> = {
    graphics: graphicsTabFields,
    upscaling: upscalingTabFields,
    quality: worldFields,
    effects: postfxFields,
    game: ['language', 'hotkeyLanguage', 'ui_font_size', 'uiScale', 'rememberWindowState', 'desktopShortcut', ...dualsenseFields, ...gameTabLaunchFields],
    folders: [...gameTabPathKeys],
    advanced: [...advancedEngineFields, ...advancedOverrideFields, 'shaderReplace', ...experimental],
  }
  return settingsTabs.map(tab => ({ ...tab, keys: sections[tab.id] }))
}

// Only When::Start settings must wait for another launch. When::Reset
// settings can also take effect when the game recreates its renderer.
export const startOnly = new Set([
  'resolution', 'hdr', 'depth_of_field', 'vignette', 'aim_vignette', 'dark_edges',
  'heat_haze', 'reflection_quality', 'prompts',
])
