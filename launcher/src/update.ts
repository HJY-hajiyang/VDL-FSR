import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import type { DiagnosticStatus } from './api/diagnostics'
import { icons, pathsReady } from './controls'
import { setNotice } from './feedback'
import { t } from './i18n'
import { el, formatBytes, isBusyProcess, tx } from './render'
import { state } from './state'
import { esc } from './ui'
import { LAUNCHER_VERSION } from './version'
import type { PendingUpdate, UpdateProgress } from './types'

type UpdateDownload = {
  name: string
  url: string
  size: number
  sha256: string
  clear_cache: string[]
  prepare_shaders: boolean
}

type UpdateInfo = {
  has_update: boolean
  current: string
  latest: string
  tag: string
  url: string
  published_at: string
  prerelease: boolean
  notes: string
  download: UpdateDownload | null
}

const CACHE_KEY = 'vdl-fsr:update-check'
// 只用于启动时先显示上次结果；每次启动仍会在后台重新校验。
const CACHE_TTL = 10 * 60 * 1000

let result: UpdateInfo | undefined
let checking = false
let inflight: Promise<UpdateInfo | undefined> | undefined
let scheduled = false
let progressDialog: HTMLDialogElement | undefined

function versionLabel(raw: string): string {
  return raw.replace('-', '')
}

function readCache(): UpdateInfo | undefined {
  try {
    const raw = localStorage.getItem(CACHE_KEY)
    if (!raw) return undefined
    const cached = JSON.parse(raw) as { at: number; info: UpdateInfo }
    if (!cached?.info || Date.now() - cached.at > CACHE_TTL) return undefined
    return cached.info
  } catch {
    return undefined
  }
}

function writeCache(info: UpdateInfo): void {
  try {
    localStorage.setItem(CACHE_KEY, JSON.stringify({ at: Date.now(), info }))
  } catch {
    // 缓存不可用不影响检查本身。
  }
}

function paint(): void {
  const button = document.getElementById('check-update') as HTMLButtonElement | null
  const label = document.getElementById('check-update-label')
  if (!button || !label) return
  button.classList.remove('is-checking', 'is-latest', 'is-update', 'is-error')
  if (state.updating) {
    button.classList.add('is-checking')
    button.disabled = true
    button.title = ''
    label.textContent = tx('Updating…')
    return
  }
  if (checking) {
    button.classList.add('is-checking')
    button.disabled = true
    button.title = ''
    label.textContent = tx('Checking…')
    return
  }
  button.disabled = false
  if (!result) {
    button.title = ''
    label.textContent = tx('Check for updates')
    return
  }
  const latestLabel = versionLabel(result.latest)
  if (result.has_update) {
    const channel = result.prerelease ? tx('Beta') : tx('Stable')
    button.classList.add('is-update')
    button.title = result.download ? tx('Download and install the update') : tx('Open the release page')
    label.textContent = tx('Update {0} · {1}', latestLabel, channel)
    return
  }
  button.classList.add('is-latest')
  button.title = ''
  label.textContent = tx('Up to date · {0}', latestLabel)
}

export function refreshUpdateButton(): void {
  paint()
}

export function renderUpdateButton(): string {
  if (!scheduled) {
    scheduled = true
    setTimeout(() => void checkForUpdates(), 4000)
  }
  return `<button type="button" class="update-btn" id="check-update" data-action="check-update">${icons.refresh}<span id="check-update-label">${tx('Check for updates')}</span></button>`
}

async function fetchUpdate(showProgress: boolean): Promise<UpdateInfo | undefined> {
  if (inflight) return inflight
  checking = true
  if (showProgress) paint()
  inflight = (async () => {
    try {
      const fresh = await invoke<UpdateInfo>('check_update', { current: LAUNCHER_VERSION })
      result = fresh
      writeCache(fresh)
      checking = false
      paint()
      return fresh
    } catch (error) {
      checking = false
      if (!showProgress && result) {
        paint()
        return undefined
      }
      const reason = error instanceof Error ? error.message : String(error ?? '')
      const button = document.getElementById('check-update') as HTMLButtonElement | null
      const label = document.getElementById('check-update-label')
      if (button) {
        button.disabled = false
        button.classList.add('is-error')
        // The reason (a rate-limited GitHub, no network) on hover: the label
        // alone cannot say why.
        if (reason) button.title = reason
      }
      if (label) label.textContent = tx('Check failed · Retry')
      return undefined
    } finally {
      inflight = undefined
    }
  })()
  return inflight
}

export async function checkForUpdates(options: { force?: boolean } = {}): Promise<UpdateInfo | undefined> {
  if (!options.force) {
    const cached = readCache()
    if (cached) {
      result = cached
      paint()
      // 启动时先显示缓存，同时在后台静默刷新，避免新版本被缓存拖住。
      void fetchUpdate(false)
      return cached
    }
  }
  return fetchUpdate(true)
}

export function onCheckUpdateClick(): void {
  if (state.updating) return
  void (async () => {
    const fresh = await fetchUpdate(true)
    const target = fresh ?? result
    if (!target?.has_update) return
    if (!target.download) {
      void invoke('open_url', { url: target.url }).catch(() => undefined)
      return
    }
    promptUpdate(target)
  })()
}

function promptUpdate(info: UpdateInfo): void {
  const download = info.download
  if (!download) return
  const channel = info.prerelease ? t('Beta') : t('Stable')
  const dialog = document.createElement('dialog')
  dialog.className = 'save-confirm update-confirm'
  dialog.innerHTML = `
    <h2>${esc(t('Update available'))}</h2>
    <div id="confirm-body">
      <p>${esc(t('Update from {0} to {1} ({2})?', versionLabel(info.current), versionLabel(info.latest), channel))}</p>
      ${download.size > 0 ? `<p>${esc(t('Download size: {0}', formatBytes(download.size)))}</p>` : ''}
      <p>${esc(t('The launcher downloads and verifies the update, replaces the files it ships (the game exe, this launcher, shader-replace and pipelines-list), keeps your settings, mods and runtimes, then restarts and rebuilds the shader caches.'))}</p>
    </div>
    <form method="dialog" class="version-actions">
      <button class="btn sm" value="later" autofocus>${esc(t('Later'))}</button>
      <button class="btn sm" value="release">${esc(t('Open the release page'))}</button>
      <button class="btn sm primary" value="update">${esc(t('Update now'))}</button>
    </form>`
  dialog.onkeydown = event => {
    if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault()
  }
  document.body.append(dialog)
  dialog.addEventListener('close', () => {
    const choice = dialog.returnValue
    dialog.remove()
    if (choice === 'update') void runUpdate(info)
    else if (choice === 'release') void invoke('open_url', { url: info.url }).catch(() => undefined)
  }, { once: true })
  dialog.showModal()
}

function showProgressDialog(title: string): HTMLDialogElement {
  progressDialog?.remove()
  const dialog = document.createElement('dialog')
  dialog.className = 'save-confirm update-progress-dialog'
  dialog.innerHTML = `
    <h2 id="update-progress-title">${esc(title)}</h2>
    <div id="update-progress-body">
      <p id="update-progress-message"></p>
      <div class="runtime-progress-meta"><span id="update-progress-label"></span><span id="update-progress-pct"></span></div>
      <div class="progress-track" id="update-progress-track"><div class="progress-fill" id="update-progress-fill"></div></div>
    </div>`
  dialog.addEventListener('cancel', event => {
    if (state.updating) event.preventDefault()
  })
  document.body.append(dialog)
  dialog.showModal()
  progressDialog = dialog
  paintProgress()
  return dialog
}

function paintProgress(): void {
  if (!progressDialog) return
  const progress = state.updateProgress
  if (!progress) return
  const message = el('update-progress-message')
  if (message) message.textContent = t(progress.message)
  const label = el('update-progress-label')
  const pct = el('update-progress-pct')
  const track = el('update-progress-track')
  const fill = el('update-progress-fill')
  const hasTotal = progress.total != null && progress.total > 0
  const sizeText = hasTotal
    ? `${formatBytes(Math.min(progress.done, progress.total!))} / ${formatBytes(progress.total!)}`
    : progress.done > 0 ? formatBytes(progress.done) : ''
  if (label) label.textContent = sizeText
  const percent = hasTotal ? Math.min(100, Math.round((progress.done / progress.total!) * 100)) : null
  if (pct) pct.textContent = percent != null ? `${percent}%` : '…'
  if (track && fill) {
    track.classList.toggle('indeterminate', !hasTotal)
    fill.style.width = percent != null ? `${percent}%` : '34%'
  }
}

export function handleUpdateProgress(payload: UpdateProgress): void {
  state.updateProgress = payload
  paintProgress()
}

function showErrorDialog(title: string, message: string, releaseUrl: string): void {
  const dialog = document.createElement('dialog')
  dialog.className = 'save-confirm update-confirm'
  dialog.innerHTML = `
    <h2>${esc(title)}</h2>
    <div id="confirm-body"><p>${esc(message)}</p></div>
    <form method="dialog" class="version-actions">
      <button class="btn sm" value="release">${esc(t('Open the release page'))}</button>
      <button class="btn sm primary" value="close" autofocus>${esc(t('Close'))}</button>
    </form>`
  document.body.append(dialog)
  dialog.addEventListener('close', () => {
    const choice = dialog.returnValue
    dialog.remove()
    if (choice === 'release' && releaseUrl) void invoke('open_url', { url: releaseUrl }).catch(() => undefined)
  }, { once: true })
  dialog.showModal()
}

async function runUpdate(info: UpdateInfo): Promise<void> {
  const download = info.download
  if (!download || state.updating) return
  if (isBusyProcess() || state.runtimeBusy || state.setupBusy || state.modsBusy) {
    setNotice(t('Finish or stop the current operation before updating.'), true)
    return
  }
  state.updating = true
  state.updateProgress = { phase: 'download', message: t('Starting update…'), done: 0, total: download.size || null }
  refreshUpdateButton()
  showProgressDialog(t('Updating VDL-FSR'))
  try {
    await invoke('download_update', {
      version: info.latest,
      url: download.url,
      name: download.name,
      size: download.size,
      sha256: download.sha256,
    })
    state.updateProgress = { phase: 'replace', message: t('Installing update…'), done: 0, total: null }
    paintProgress()
    await invoke('apply_update', {
      version: info.latest,
      clearCache: download.clear_cache,
      prepareShaders: download.prepare_shaders,
    })
    state.updateProgress = { phase: 'restart', message: t('Restarting the launcher…'), done: 1, total: 1 }
    paintProgress()
  } catch (error) {
    progressDialog?.remove()
    progressDialog = undefined
    state.updating = false
    state.updateProgress = undefined
    refreshUpdateButton()
    const message = String(error instanceof Error ? error.message : error).replace(/^Error:\s*/, '')
    showErrorDialog(t('Update failed'), message, info.url)
  }
}

async function prepareAfterUpdate(pending: PendingUpdate): Promise<void> {
  const label = versionLabel(pending.version)
  state.updating = true
  state.updateProgress = { phase: 'prepare', message: t('Preparing shaders…'), done: 0, total: null }
  refreshUpdateButton()
  showProgressDialog(t('Preparing shaders for {0}…', label))
  const started = Date.now()
  while ((!state.ready || !pathsReady('shaders', state.pathStates)) && Date.now() - started < 20000) {
    await new Promise(resolve => setTimeout(resolve, 300))
  }
  if (!state.ready || !pathsReady('shaders', state.pathStates)) {
    progressDialog?.remove()
    progressDialog = undefined
    state.updating = false
    state.updateProgress = undefined
    refreshUpdateButton()
    setNotice(t('Updated to {0}. Press Prepare shaders on the Play page before playing.', label))
    return
  }
  const stop = await listen<DiagnosticStatus>('process-status', ({ payload }) => {
    if (payload.kind !== 'shaders') return
    if (payload.active) {
      state.updateProgress = {
        phase: 'prepare',
        message: payload.message || t('Preparing shaders…'),
        done: payload.done ?? 0,
        total: payload.total ?? null,
      }
      paintProgress()
      return
    }
    stop()
    void finishPreparedUpdate(payload)
  })
  try {
    await invoke<void>('start_process', { config: state.config, kind: 'shaders', changes: {} })
  } catch (error) {
    stop()
    progressDialog?.remove()
    progressDialog = undefined
    state.updating = false
    state.updateProgress = undefined
    refreshUpdateButton()
    setNotice(error, true)
  }
}

async function finishPreparedUpdate(status: DiagnosticStatus): Promise<void> {
  const pending = state.updatePending
  const label = pending ? versionLabel(pending.version) : ''
  progressDialog?.remove()
  progressDialog = undefined
  state.updating = false
  state.updateProgress = undefined
  refreshUpdateButton()
  if (status.failed || status.cancelled) {
    setNotice(t('Shader preparation did not finish. Press Prepare shaders before playing.'), true)
    return
  }
  try {
    await invoke('finish_update')
  } catch {
    // The next start will clean up if this fails.
  }
  state.updatePending = undefined
  setNotice(t('Updated to {0}.', label))
}

export async function initUpdate(): Promise<void> {
  try {
    const pending = await invoke<PendingUpdate | null>('pending_update', { current: LAUNCHER_VERSION })
    if (!pending) return
    state.updatePending = pending
    if (!pending.prepare_shaders) {
      await invoke('finish_update').catch(() => undefined)
      state.updatePending = undefined
      setNotice(t('Updated to {0}.', versionLabel(pending.version)))
      return
    }
    void prepareAfterUpdate(pending)
  } catch {
    // A failed recovery check must never keep the launcher from opening.
  }
}
