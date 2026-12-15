<script lang="ts">
  // The Update helper button of a machine card (or of a Not watched row of the Security page), with "Updating…" while it runs and the result sentence after. Same call and wording as the Environment tab.
  import { cardUpdate, UPDATE_BUTTON, UPDATE_EXPLANATION, UPDATING_TEXT } from '../lib/helperUpdate.ts'
  import { HelperUpdater } from '../lib/helperUpdater.svelte.ts'
  import type { Machine } from '../lib/types.ts'

  /** The machine card and a row of the Security page both use it: all it needs of a machine is who it is and what its helper says. */
  let { machine, onChanged }: { machine: Pick<Machine, 'id' | 'agent_build' | 'update' | 'state' | 'state_pending'>; onChanged: () => void } = $props()
  const updater = new HelperUpdater()
  const offer = $derived(cardUpdate(machine))
  const outcome = $derived(updater.outcome)

  async function update() {
    await updater.run(machine.id)
    onChanged()
  }
</script>

{#if offer.button || updater.updating}
  <div class="cu" data-card-update>
    <button class="btn update sm" type="button" disabled={updater.updating} aria-busy={updater.updating} title={UPDATE_EXPLANATION} onclick={update}>{updater.updating ? UPDATING_TEXT : UPDATE_BUTTON}</button>
  </div>
{/if}
{#if offer.note}<p class="cu-note">{offer.note}</p>{/if}
{#if outcome}
  <p class="cu-out {outcome.tone}" role={outcome.tone === 'bad' ? 'alert' : 'status'} data-card-outcome><b>{outcome.title}.</b> {outcome.detail}</p>
{/if}

<style>
  /* The card puts the button in its own reserved row, so the margin comes from there. */
  .cu { margin-top: 0; flex-shrink: 0; }
  .cu :global(.btn) { white-space: nowrap; }
  .cu-note, .cu-out { margin: 8px 0 0; font-size: 12.5px; line-height: 1.45; overflow-wrap: anywhere; }
  .cu-note { color: var(--warn); }
  .cu-out { padding: 8px 10px; border: 1px solid; border-left-width: 3px; border-radius: 6px; }
  .cu-out.ok { border-color: var(--ok-note-line); border-left-color: var(--ok); background: var(--ok-note-bg); color: var(--ok-note-text); }
  .cu-out.warn { border-color: var(--warn-note-line); border-left-color: var(--warn-line); background: var(--warn-note-bg); color: var(--warn-note-title); }
  .cu-out.bad { border-color: var(--danger-note-line); border-left-color: var(--danger-note-bar); background: var(--danger-note-bg); color: var(--danger-note-text); }
</style>
