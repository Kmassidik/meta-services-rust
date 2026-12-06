<script lang="ts">
  // The SSH keys stored on the machine's own host account: the names (comments) and key types the helper read from
  // authorized_keys. Read only: keys are managed where they are used, never from this page. Key material never reaches here.
  import { untrack } from 'svelte'
  import { sshIdentities } from '../../lib/api.ts'
  import { identityLine, type SshIdentitiesAnswer } from '../../lib/sshIdentities.ts'
  import { MACHINE_UNREACHABLE_TEXT } from '../../lib/machineOffline.ts'

  interface Props {
    machineId: string
    /** False while the machine is offline, so nothing is asked and the offline words show at once. */
    online: boolean
  }

  let { machineId, online }: Props = $props()

  let answer = $state<SshIdentitiesAnswer | null>(null)
  let failed = $state(false)
  let asked = 0

  const keys = $derived(answer?.identities ?? [])

  /** One read when the section is shown. Only the newest answer counts. */
  async function load(id: string) {
    const turn = ++asked
    try {
      const next = await sshIdentities(id)
      if (turn !== asked) return
      answer = next
      failed = false
    } catch {
      if (turn !== asked) return
      failed = true
    }
  }

  // A change of machine starts from a fresh answer; the load itself is untracked so the reply cannot restart the effect.
  $effect(() => {
    const id = machineId
    untrack(() => {
      answer = null
      failed = false
      if (online) void load(id)
    })
  })
</script>

<section class="card" aria-label="SSH keys">
  <h2 class="head">SSH keys {#if answer}<span class="count">({answer.count})</span>{/if}</h2>
  {#if !online}
    <p class="empty">{MACHINE_UNREACHABLE_TEXT}</p>
  {:else if failed && !answer}
    <p class="empty">{MACHINE_UNREACHABLE_TEXT}</p>
  {:else if !answer}
    <p class="empty">Loading…</p>
  {:else if keys.length === 0}
    <p class="empty">No SSH keys on this machine</p>
  {:else}
    <ul class="list">
      {#each keys as one, place (place)}
        <li>{identityLine(one)}</li>
      {/each}
    </ul>
  {/if}
</section>

<style>
  .card { border: 1px solid var(--line); background: var(--surface); padding: 14px 16px; margin-top: 14px; }
  .head { margin: 0 0 8px; font: 700 13px var(--mono); letter-spacing: 0.1em; text-transform: uppercase; display: flex; align-items: center; gap: 8px; }
  .count { font: 12px var(--mono); color: var(--m60); margin-left: 6px; }
  .list { list-style: none; margin: 0; padding: 0; display: grid; gap: 4px; font-family: var(--mono); font-size: 12px; overflow-wrap: anywhere; }
  .empty { margin: 0; font: 12px var(--mono); color: var(--m50); }
</style>
