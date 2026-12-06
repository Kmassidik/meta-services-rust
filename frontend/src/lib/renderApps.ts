// Which programs on a machine count as render or encode work. Pure functions, no DOM, no network: the Render tab asks for the machine's numbers and matches names here.
import type { StatsGpu, StatsGpuProgram, StatsProcess } from './types.ts'

/** Fragments of the names of well-known render, encode and 3D programs, lowercase. A program whose name contains one counts as a render app. */
export const RENDER_PATTERNS: readonly string[] = [
  'blender', 'ffmpeg', 'handbrake', 'nuke', 'afterfx', 'cinema4d', 'davinci', 'resolve', 'premiere',
  'vray', 'octane', 'redshift', 'keyshot', 'unreal', 'unity', 'arnold',
]

const containsAny = (name: string, patterns: readonly string[]): boolean => {
  const lower = name.toLowerCase()
  return patterns.some((pattern) => lower.includes(pattern))
}

/** The programs of the machine whose name names a known render or encode app. */
export function renderProcesses(processes: readonly StatsProcess[], patterns: readonly string[] = RENDER_PATTERNS): StatsProcess[] {
  return processes.filter((process) => containsAny(process.name, patterns))
}

/** The programs a GPU reports holding (NVIDIA only), flattened out of all the GPUs. */
export const gpuRenderProcesses = (gpus: readonly StatsGpu[]): StatsGpuProgram[] => gpus.flatMap((gpu) => gpu.processes ?? [])

/** True when the machine runs a known render app either on the CPU or on a GPU. */
export const isRendering = (processes: readonly StatsProcess[], gpus: readonly StatsGpu[], patterns: readonly string[] = RENDER_PATTERNS): boolean =>
  renderProcesses(processes, patterns).length > 0 || gpuRenderProcesses(gpus).length > 0
