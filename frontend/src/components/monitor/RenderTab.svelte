<script lang="ts">
  // The Rendering tab of a machine's page: which known render or encode programs run now, the GPUs' use over the last hour, and how much of the GPU memory is booked for VMs.
  // The last hour is fetched once like on the Live tab, then a point is added from this tab's own polling every interval. Empty state: "No render apps running."
  import { untrack } from 'svelte'
  import MetricCard from './MetricCard.svelte'
  import TimeChart from './charts/TimeChart.svelte'
  import Bar from './Bar.svelte'
  import { getMachineHistory, getMachineStats } from '../../lib/api.ts'
  import { appendPoint, DEFAULT_INTERVAL_SECONDS, mergeHistory, pointFromReading, pointsFromHistory, type LivePoint } from '../../lib/liveSeries.ts'
  import { gpuInfos, gpuUseChart } from '../../lib/gpuChart.ts'
  import { bookingPercent, bookingText, readGpuBooking } from '../../lib/gpuBooking.ts'
  import { formatBytes, formatProcessCpu } from '../../lib/stats.ts'
  import { pollIntervalMs } from '../../lib/stats.ts'
  import { browserEnvironment, startPolling } from '../../lib/statsPoll.ts'
  import { renderProcesses, isRendering, gpuRenderProcesses } from '../../lib/renderApps.ts'
  import type { Machine, MachineStatsReply, StatsProcess } from '../../lib/types.ts'

  const MS_PER_SECOND = 1000
  const HISTORY_FAILED = 'The last hour could not be read, so the chart starts from now.'
  const NO_RENDERING = 'No render apps running.'
  const RENDERING_PREFIX = 'Rendering: '
  const NO_GPU_PROGRAMS = 'No program holds GPU memory right now.'
  const NO_MATCHES = 'No known render app is running on this machine.'

  let { machine, active = true }: { machine: Machine; active?: boolean } = $props()
  const id = $derived(machine.id)
  let reply = $state<MachineStatsReply | null>(null)
  let points = $state<LivePoint[]>([])
  let intervalSeconds = $state(DEFAULT_INTERVAL_SECONDS)
  let historyFailed = $state(false)
  let failed = $state(false)
  let historyAsked = false

  const stats = $derived(reply?.stats ?? null)
  const running = $derived(reply?.state === 'online' && stats !== null && isRendering(stats.processes, stats.gpus))
  const matched = $derived<StatsProcess[]>(stats === null ? [] : renderProcesses(stats.processes))
  const gpuPrograms = $derived(stats === null ? [] : gpuRenderProcesses(stats.gpus))
  const infos = $derived(gpuInfos(stats?.gpus ?? []))
  const useChart = $derived(gpuUseChart(points, infos))
  const booking = $derived(readGpuBooking(machine.gpu_booking))
  const status = $derived(running ? `${RENDERING_PREFIX}${matched.length + gpuPrograms.length} app${matched.length + gpuPrograms.length === 1 ? '' : 's'}` : NO_RENDERING)

  /** Like on the Live tab: an answer that arrives after this run lost charge is thrown away. */
  async function load(current: () => boolean) {
    try {
      const next = await getMachineStats(id, true)
      if (!current()) return
      reply = next
      failed = false
      const point = pointFromReading(next, Math.floor(Date.now() / MS_PER_SECOND))
      if (point) points = appendPoint(points, point, intervalSeconds)
    } catch {
      if (current()) failed = true
    }
  }

  /** The parent's last hour, once. A live point that arrived first is kept when it is newer. */
  async function loadHistory() {
    if (historyAsked) return
    historyAsked = true
    try {
      const history = await getMachineHistory(id)
      intervalSeconds = history.interval_seconds
      points = mergeHistory(pointsFromHistory(history), points)
    } catch {
      historyFailed = true
    }
  }

  $effect(() => {
    if (!active) return
    return untrack(() => {
      let running = true
      void loadHistory()
      const environment = browserEnvironment()
      const wait = () => pollIntervalMs({ liveTabVisible: true, pageVisible: environment.isVisible(), failed })
      const stop = startPolling(environment, wait, () => load(() => running))
      return () => {
        running = false
        stop()
      }
    })
  })
</script>

<section class="render" aria-label="Rendering" data-testid="render-tab">
  <p class="status" data-testid="render-status" class:on={running}>{status}</p>
  {#if historyFailed}<p class="note" role="status">{HISTORY_FAILED}</p>{/if}
  {#if useChart}
    <MetricCard label="GPU use">
      <TimeChart model={useChart} label="GPU use" {intervalSeconds} />
    </MetricCard>
  {/if}
  {#if stats}
    <table class="procs" data-testid="render-table">
      <thead><tr><th>Name</th><th class="r">CPU</th><th class="r">Memory</th></tr></thead>
      <tbody>
        {#each matched as process (process.pid)}
          <tr><td class="name">{process.name}</td><td class="r nums">{formatProcessCpu(process.cpu_percent)}</td><td class="r nums">{formatBytes(process.memory_bytes)}</td></tr>
        {:else}
          <tr><td colspan="3" class="none">{NO_MATCHES}</td></tr>
        {/each}
      </tbody>
    </table>
    {#if gpuPrograms.length > 0}
      <table class="procs" data-testid="render-gpu-table">
        <thead><tr><th>GPU program</th><th class="r">Memory</th></tr></thead>
        <tbody>
          {#each gpuPrograms as program (program.name)}
            <tr><td class="name">{program.name}</td><td class="r nums">{formatBytes(program.memory_bytes)}</td></tr>
          {/each}
        </tbody>
      </table>
    {:else if running}
      <p class="none">{NO_GPU_PROGRAMS}</p>
    {/if}
  {/if}
  {#if booking}
    <MetricCard label="GPU booking">
      <p class="none">{bookingText(booking)}</p>
      <Bar percent={bookingPercent(booking)} label="GPU memory booked for VMs" />
    </MetricCard>
  {/if}
</section>

<style>
  .render { display: grid; gap: 16px; }
  .status { margin: 0; font-family: var(--mono); font-size: 12px; color: var(--m50); }
  .status.on { color: var(--text); font-weight: 700; }
  .note { margin: 0; font-family: var(--mono); font-size: 12px; color: var(--warn); }
  .none { margin: 0; color: var(--m50); font-size: 12px; }
  .procs { width: 100%; border-collapse: collapse; font-family: var(--mono); font-size: 12px; }
  .procs th { text-align: left; font-size: 10px; font-weight: 400; text-transform: uppercase; letter-spacing: 0.08em; color: var(--m40); padding: 0 8px 6px; border-bottom: 1px solid var(--line); }
  .procs td { padding: 5px 8px; border-bottom: 1px solid var(--surface-2); }
  .r { text-align: right; }
  .name { max-width: 380px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 700; }
  .nums { font-variant-numeric: tabular-nums; }
</style>
