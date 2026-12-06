<script lang="ts">
  // One machine, not one VM: how it is doing right now (Live), the VMs on it, what fills its disk (Storage), what it is and how it is set (Environment), and what has happened on it (Activity).
  import Owl from '../components/Owl.svelte'
  import StatePill from '../components/StatePill.svelte'
  import IconButton from '../components/IconButton.svelte'
  import { MACHINE_ICONS, RENAME_LABEL } from '../lib/machineIcons.ts'
  import Activity from '../components/Activity.svelte'
  import DeploymentsView from '../components/deployments/DeploymentsView.svelte'
  import EnvironmentTab from '../components/environment/EnvironmentTab.svelte'
  import MachineAlerts from '../components/environment/MachineAlerts.svelte'
  import Monitor from '../components/monitor/Monitor.svelte'
  import RenderTab from '../components/monitor/RenderTab.svelte'
  import NetworkTab from '../components/monitor/NetworkTab.svelte'
  import PowerTab from '../components/power/PowerTab.svelte'
  import PendingVms from '../components/vms/PendingVms.svelte'
  import StorageTab from '../components/storage/StorageTab.svelte'
  import { machineTabs, nextTab, pollsLive, type MachineTab } from '../lib/machineTabs.ts'
  import { actionLabel } from '../lib/action.ts'
  import { ActionState } from '../lib/action.svelte.ts'
  import { pendingFor, type PendingVm } from '../lib/pendingVms.ts'
  import { machineTabFromRoute } from '../lib/routes.ts'
  import { openConsole } from '../lib/terminalStore.svelte.ts'
  import type { Command, Machine, RemoteMachineInfo, Workload } from '../lib/types.ts'

  interface Props {
    machine: Machine | undefined
    remote: RemoteMachineInfo | null
    commands: Command[]
    /** VMs being made, on any machine; this page shows the ones for its own machine. */
    pending: PendingVm[]
    /** The address of the page, which may name a tab (&tab=). */
    route: string
    now: number
    pinned: string | null | undefined
    /** The highest helper version any machine reports, to mark an old one. */
    newestHelper: string | null
    /** How many chat versions the parent has built. */
    chatsBuilt: number
    onCreate: (machine: Machine) => void
    onRemove: (machine: Machine) => void
    onRename: (machine: Machine) => void
    /** Look at this machine again over SSH: the Check, with its address and user from the record. */
    onCheck: (machine: Machine) => void
    onAct: (machine: Machine, workload: Workload, action: 'start' | 'stop') => Promise<void>
    onDelete: (machine: Machine, workload: Workload) => void
    onOpenChat: (machine: Machine, workload: Workload | null) => void
    onInstall: (machine: Machine, workload: Workload | null) => Promise<unknown>
    /** Ruvio on or off for the machine. Answers the parent's refusal text, or null when it went through. */
    onRuvio: (machine: Machine, on: boolean) => Promise<unknown>
    /** Something changed on the parent (settings saved, Ruvio switched): read the machines again. */
    onChanged: () => void
  }

  let { machine, remote, commands, pending, route, now, pinned, newestHelper, chatsBuilt, onCreate, onRemove, onRename, onCheck, onAct, onDelete, onOpenChat, onInstall, onRuvio, onChanged }: Props = $props()
  /** The tab the person picked; empty until they pick one, so the address decides which tab opens. */
  let picked: MachineTab | null = $state(null)
  const tab = $derived(picked ?? machineTabFromRoute(route))
  const activity = $derived(commands.filter((command: Command) => command.machine === machine?.id))
  const making = $derived(machine ? pendingFor(pending, machine.id) : [])
  const tabs = $derived(machineTabs())
  const readyForVms = $derived(machine?.state !== 'offline' && !machine?.problems?.length)
  /** The page's own Check again: one press opens the check dialog, and nothing more starts until it is open. */
  const checking = new ActionState()
  const checkLabel = $derived(actionLabel(checking.view, 'Check again', 'Opening…'))

  function startCheck() {
    if (!machine) return
    void checking.run(async () => onCheck(machine))
  }

  // A new address (another machine, or a link that names a tab) starts from what the address says.
  $effect(() => {
    void route
    picked = null
  })

  const tabId = (id: MachineTab) => `machine-tab-${id}`
  const panelId = (id: MachineTab) => `machine-panel-${id}`

  function onTabKey(event: KeyboardEvent, from: MachineTab) {
    const target = nextTab(from, event.key)
    if (target === null) return
    event.preventDefault()
    picked = target
    document.getElementById(tabId(target))?.focus()
  }
</script>

{#if !machine}
  <div class="empty stage"><Owl name="notFound" />No machine with that name. <a class="btn" href="#/machines">← Machines</a></div>
{:else}
  <div class="phead">
    <div>
      <div class="titleline"><h1 class="name">{machine.name}</h1><IconButton label={RENAME_LABEL} subject={machine.name} icon={MACHINE_ICONS.pencil} text="Rename" onclick={() => onRename(machine)} /><StatePill state={machine.state} />{#if machine.problems?.length}<span class="tag warn">Needs setup</span>{/if}</div>
      <div class="crumb"><a href="#/">Overview</a> › <a href="#/machines">Machines</a> › {machine.id}</div>
    </div>
    <div class="sp">
      <button class="btn line sm" type="button" disabled={checking.busy} aria-busy={checking.busy} onclick={startCheck} title="Look at this machine again over SSH. Nothing is installed unless you ask for it.">{checkLabel}</button>
      <button class="btn line sm" type="button" disabled={machine.state !== 'online'} title={machine.state === 'online' ? 'Open a shell on this machine itself' : 'The machine is offline.'} onclick={() => openConsole({ machine: machine.id, workload: 'host', name: `${machine.name} — host shell` })}>Host terminal</button>
      <button class="btn green sm" type="button" disabled={!readyForVms} title={readyForVms ? '' : 'This machine cannot create VMs yet.'} onclick={() => onCreate(machine)}>＋ Create a VM here</button>
      <button class="btn danger sm" type="button" onclick={() => onRemove(machine)} aria-label="Remove {machine.name}">Remove</button>
    </div>
  </div>

  <MachineAlerts {machine} onCheck={() => onCheck(machine)} />
  <PendingVms pending={making} showMachine={false} compact />

  <div class="tabs" role="tablist" aria-label="This machine">
    {#each tabs as { id, label } (id)}
      <button type="button" role="tab" id={tabId(id)} class:on={tab === id} aria-selected={tab === id} aria-controls={panelId(id)} tabindex={tab === id ? 0 : -1} onclick={() => (picked = id)} onkeydown={(event) => onTabKey(event, id)}>{label}</button>
    {/each}
  </div>

  <div class="tabbody" role="tabpanel" id={panelId('live')} aria-labelledby={tabId('live')} hidden={tab !== 'live'}>
    {#key machine.id}<Monitor {machine} {now} active={pollsLive(tab)} />{/key}
  </div>
  <div class="tabbody" role="tabpanel" id={panelId('network')} aria-labelledby={tabId('network')} hidden={tab !== 'network'}>
    {#if tab === 'network'}{#key machine.id}<NetworkTab {machine} />{/key}{/if}
  </div>
  <div class="tabbody" role="tabpanel" id={panelId('power')} aria-labelledby={tabId('power')} hidden={tab !== 'power'}>
    {#if tab === 'power'}{#key machine.id}<PowerTab {machine} />{/key}{/if}
  </div>
  <div class="tabbody" role="tabpanel" id={panelId('vms')} aria-labelledby={tabId('vms')} hidden={tab !== 'vms'}>
    {#if tab === 'vms'}
      <DeploymentsView {machine} {commands} {pinned} making={making.length} onCreate={() => onCreate(machine)} {onAct} {onDelete} {onOpenChat} {onInstall} />
    {/if}
  </div>
  <div class="tabbody" role="tabpanel" id={panelId('rendering')} aria-labelledby={tabId('rendering')} hidden={tab !== 'rendering'}>
    {#if tab === 'rendering'}{#key machine.id}<RenderTab {machine} />{/key}{/if}
  </div>
  <div class="tabbody" role="tabpanel" id={panelId('storage')} aria-labelledby={tabId('storage')} hidden={tab !== 'storage'}>
    {#if tab === 'storage'}
      {#key machine.id}<StorageTab {machine} {now} />{/key}
    {/if}
  </div>
  <div class="tabbody" role="tabpanel" id={panelId('environment')} aria-labelledby={tabId('environment')} hidden={tab !== 'environment'}>
    {#if tab === 'environment'}
      {#key machine.id}
        <EnvironmentTab {machine} {remote} {now} {newestHelper} {chatsBuilt} {onRuvio} {onOpenChat} {onChanged} />
      {/key}
    {/if}
  </div>
  <div class="tabbody" role="tabpanel" id={panelId('activity')} aria-labelledby={tabId('activity')} hidden={tab !== 'activity'}>
    {#if tab === 'activity'}<Activity commands={activity} {now} />{/if}
  </div>
{/if}

<style>
  .titleline { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
  .name { letter-spacing: 0; text-transform: none; font-size: 18px; }
  .crumb { margin-top: 4px; }
  .tabs { display: flex; overflow-x: auto; border-bottom: 1px solid var(--line); padding: 0 28px; }
  .tabs button { background: none; border: 0; border-bottom: 2px solid transparent; padding: 12px 16px; font-family: var(--mono); font-size: 12px; color: var(--m50); margin-bottom: -1px; white-space: nowrap; }
  .tabs button.on { color: var(--text); border-bottom-color: var(--accent-mark); font-weight: 700; }
  .tabbody { padding: 24px 28px; }
  @media (max-width: 820px) { .tabs, .tabbody { padding-left: 16px; padding-right: 16px; } }
</style>
