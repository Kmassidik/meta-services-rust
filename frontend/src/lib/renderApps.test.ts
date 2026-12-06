import { test, expect } from 'bun:test'
import { isRendering, renderProcesses, RENDER_PATTERNS, gpuRenderProcesses } from './renderApps.ts'
import type { StatsGpu, StatsProcess } from './types.ts'

const proc = (name: string): StatsProcess => ({ pid: 1, name, user: 'mac', cpu_percent: 12.5, memory_bytes: 1024 })

const gpu = (processes?: StatsGpu['processes']): StatsGpu => ({
  name: 'RTX 5090', utilization_percent: 90, memory_used_bytes: 1, memory_total_bytes: 2, temperature_celsius: 50, processes,
})

test('a render app is matched whatever its letter case or file ending', () => {
  expect(renderProcesses([proc('blender.exe')]).map((p) => p.name)).toEqual(['blender.exe'])
  expect(renderProcesses([proc('Blender')]).length).toBe(1)
  expect(renderProcesses([proc('FFMPEG')]).length).toBe(1)
  expect(renderProcesses([proc('Cinema4D Launcher')]).length).toBe(1)
})

test('ordinary programs are not render apps', () => {
  expect(renderProcesses([proc('chrome'), proc('Finder'), proc('node')])).toEqual([])
  expect(renderProcesses([])).toEqual([])
})

test('an empty pattern list matches nothing, and a custom list replaces the built-in one', () => {
  expect(renderProcesses([proc('blender')], [])).toEqual([])
  expect(renderProcesses([proc('obs')], ['obs']).length).toBe(1)
})

test('the GPU programs of all GPUs are flattened into one list', () => {
  expect(gpuRenderProcesses([gpu([{ name: 'blender', memory_bytes: 8 }, { name: 'ffmpeg', memory_bytes: 4 }]), gpu()])).toEqual([
    { name: 'blender', memory_bytes: 8 }, { name: 'ffmpeg', memory_bytes: 4 },
  ])
  expect(gpuRenderProcesses([gpu(), gpu()])).toEqual([])
})

test('isRendering is true when either a CPU or a GPU program matches, and false when none does', () => {
  expect(isRendering([proc('blender')], [])).toBe(true)
  expect(isRendering([], [gpu([{ name: 'ffmpeg', memory_bytes: 4 }])])).toBe(true)
  expect(isRendering([proc('chrome')], [gpu()])).toBe(false)
  expect(isRendering([], [])).toBe(false)
})

test('the built-in pattern list holds the well-known render apps', () => {
  expect(RENDER_PATTERNS).toContain('blender')
  expect(RENDER_PATTERNS).toContain('ffmpeg')
  expect(RENDER_PATTERNS.length).toBeGreaterThan(10)
})
