import { renderChoices } from './ui'
import { getCurrentWebview } from '@tauri-apps/api/webview'

const UI_SCALE_KEY = 'vodka.uiScale'

const UI_SCALE_CHOICES: [string, string][] = [
  ['auto', 'Auto'],
  ['0.9', '90%'],
  ['1', '100%'],
  ['1.15', '115%'],
  ['1.3', '130%'],
  ['1.5', '150%'],
]

let appliedZoom = 0

function readUiScale(): string {
  try {
    const value = localStorage.getItem(UI_SCALE_KEY)
    return value && UI_SCALE_CHOICES.some(([v]) => v === value) ? value : 'auto'
  } catch {
    return 'auto'
  }
}

function writeUiScale(value: string): void {
  try {
    localStorage.setItem(UI_SCALE_KEY, value)
  } catch {
    // storage unavailable: the choice lasts for this session only
  }
}

// Automatic size keeps the launcher the same share of the screen at 1080p,
// 2K and 4K. Calibrated on a 2560x1440 display at 125% Windows scaling
// (2048x1152 logical pixels), where 90% reads best:
//   1080p @100% -> 85%, 2K @125% -> 90%, 4K @150% -> 115%.
const AUTO_REFERENCE_WIDTH = 2048
const AUTO_REFERENCE_HEIGHT = 1152
const AUTO_REFERENCE_ZOOM = 0.9

function autoUiZoomFor(screenWidth: number, screenHeight: number): number {
  if (!(screenWidth > 0 && screenHeight > 0)) return 1
  const target =
    AUTO_REFERENCE_ZOOM * Math.min(screenWidth / AUTO_REFERENCE_WIDTH, screenHeight / AUTO_REFERENCE_HEIGHT)
  return Math.min(1.3, Math.max(0.7, Math.round(target * 20) / 20))
}

async function autoUiZoom(): Promise<number> {
  try {
    return autoUiZoomFor(window.screen.width, window.screen.height)
  } catch {
    return 1
  }
}

async function applyUiScale(): Promise<void> {
  const pref = readUiScale()
  const zoom = pref === 'auto' ? await autoUiZoom() : Number(pref)
  if (!Number.isFinite(zoom) || Math.abs(zoom - appliedZoom) < 0.001) return
  appliedZoom = zoom
  try {
    await getCurrentWebview().setZoom(zoom)
  } catch {
    // outside Tauri (vite dev in a browser): CSS zoom is close enough
    document.documentElement.style.zoom = String(zoom)
  }
}

function renderUiScaleControl(): string {
  const current = readUiScale()
  return renderChoices('ui-scale', 'size', 'Interface size', current, UI_SCALE_CHOICES.map(([value, label]) => ({ value, label })))
}

export { applyUiScale, autoUiZoomFor, readUiScale, renderUiScaleControl, writeUiScale }
