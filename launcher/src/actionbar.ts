import { icons } from './controls'
import { t } from './i18n'
import { updateShaderDrawer } from './pages/play'
import { playWhenDone, shadersReady } from './preparation'
import { el, formatDuration, isBusyProcess, tx } from './render'
import { state } from './state'
import { esc } from './ui'

function actionbar(): string {
  return `<footer class="actionbar">
    <button type="button" class="foot-status" id="foot-status" data-action="rail-status" title="${tx('Show details')}" hidden>
      <span class="dot" id="rail-status-dot"></span>
      <span class="rail-status-text" id="rail-status-text"></span>
    </button>
    <div class="shader-progress" id="shader-progress" hidden>
      <div><span id="shader-pct" class="shader-pct">…</span><span id="shader-eta"></span></div>
      <div class="progress-track indeterminate" id="shader-track" role="progressbar" aria-label="${tx('Shader preparation progress')}">
        <div class="progress-fill" id="shader-fill"></div>
      </div>
    </div>
    <label id="play-after-label" hidden>
      <input type="checkbox" id="play-after">${tx('Play when done')}
    </label>
    <div class="launch-group">
      <button type="button" class="btn btn-prepare" data-process="shaders" id="prepare-shaders" title="${tx("Translate and cache the game's shaders ahead of play")}">
        ${icons.shaders}<span>${esc(shadersReady() ? t('Shaders ready') : t('Prepare shaders'))}</span>
      </button>
      <button type="button" class="btn primary btn-launch" id="topbar-launch" data-action="topbar-launch" disabled>
        ${icons.play}<span>${tx('Play')}</span>
      </button>
    </div>
  </footer>`
}

function statusText(): string {
  if (state.stopping) return t('Stopping…')
  if (state.process?.active) {
    if (state.process.kind === 'shaders') return ''
    const start = state.telemetry.startedAt
    return t('Running · {0}', start ? formatDuration(Date.now() - start) : '00:00')
  }
  if (state.starting) return t('Starting…')
  if (state.runtimeBusy) {
    const progress = state.runtimeProgress
    if (!progress) return t('Installing runtimes…')
    const pkg = state.packages.find(item => item.id === progress.id)
    const label = t('Installing · {0}', pkg ? t(pkg.title) : progress.id)
    return progress.total && progress.total > 0
      ? label + ' · ' + Math.min(100, Math.round(progress.bytes * 100 / progress.total)) + '%'
      : label
  }
  if (!state.ready) return t('Finish setup to play')
  return t('Ready to play')
}

function updateTopbarLiveChip(): void {
  const status = el('foot-status')
  if (!status) return
  const text = statusText()
  status.hidden = !text
  el('rail-status-text')!.textContent = text
  el('rail-status-dot')!.className = state.stopping || !state.ready ? 'dot warn' : state.process?.active ? 'dot live' : 'dot ok'
}

function updateActionbar(): void {
  const main = el<HTMLButtonElement>('topbar-launch')
  if (!main) return
  const active = !!state.process?.active
  const playing = active && state.process?.kind === 'play'
  const preparing = active && state.process?.kind === 'shaders'
  const blocked = state.stopping || state.starting || state.runtimeBusy || !!state.setupBusy
  const label = active
    ? state.stopping ? (playing ? t('Stopping…') : t('Canceling…')) : playing ? t('Stop game') : t('Cancel')
    : state.starting ? t('Starting…') : t('Play')
  main.innerHTML = `${active ? icons.stop : icons.play}<span>${esc(label)}</span>`
  main.classList.toggle('is-running', active)
  main.disabled = state.stopping || state.starting || (!active && (blocked || !state.ready))
  main.title = !active && !state.ready ? t('Finish setup to play') : ''

  const prepare = el<HTMLButtonElement>('prepare-shaders')
  if (prepare) {
    prepare.hidden = active
    prepare.disabled = blocked || active || !state.ready
    prepare.classList.toggle('is-ready', shadersReady())
    prepare.querySelector('span')!.textContent = shadersReady() ? t('Shaders ready') : t('Prepare shaders')
  }
  el('shader-progress')!.hidden = !preparing
  el('play-after-label')!.hidden = !preparing
  const after = el<HTMLInputElement>('play-after')!
  after.checked = playWhenDone()
  after.disabled = state.stopping
  updateTopbarLiveChip()
  if (preparing) updateShaderDrawer()
}

export { actionbar, updateActionbar, updateTopbarLiveChip }
