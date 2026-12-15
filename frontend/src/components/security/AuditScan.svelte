<script lang="ts">
  import { getSecurityAudit, type AuditReply } from '../../lib/securityApi.ts'
  import { browserZone, makeTimeFormat } from '../../lib/securityTime.ts'
  import type { TimeMode } from '../../lib/securityTime.ts'

  /** The viewer's time zone and the current time, so finished-at stamps match the rest of the page. */
  let { now, localZone = browserZone(), timeMode = 'local', intervalHours = 4 }: { now: number; localZone?: string; timeMode?: TimeMode; intervalHours?: number } = $props()

  let reply = $state<AuditReply | null>(null)
  let phase = $state<'loading' | 'ready' | 'error'>('loading')

  const time = $derived(makeTimeFormat(timeMode ?? 'local', localZone, now))

  $effect(() => {
    let cancelled = false
    phase = 'loading'
    getSecurityAudit().then((answer) => {
      if (cancelled) return
      reply = answer
      phase = 'ready'
    })
    return () => { cancelled = true }
  })

  const STATUS_CLASS: Record<string, string> = { ok: 'ok', warn: 'warn', fail: 'fail', error: 'error' }
  const finished = (stamp: number) => time.show(new Date(stamp * 1000).toISOString())
</script>

<section class="tile" data-testid="security-audit">
  <h2>Audit scan</h2>
  <p class="hint">A full security audit of every machine, run on a fixed schedule over the parent's SSH channel. Read-only checks: disk, SSH auth settings, listening ports, pending updates, ban list.</p>
  {#if phase === 'ready' && reply?.next_run_at}
    <p class="next" role="status">Guardian scheduler: next audit {finished(reply.next_run_at)} — every {reply.interval_hours} hours, read-only.</p>
  {/if}
  {#if phase === 'loading'}
    <p class="muted" role="status">Loading audit results…</p>
  {:else if phase === 'error'}
    <p class="banner" role="alert">The audit results could not be loaded.</p>
  {:else if !reply || reply.scans.length === 0}
    <p class="muted" role="status">
      The guardian is on watch: every machine is audited every {reply?.interval_hours ?? intervalHours} hours, read-only.
      The first scan is running now — findings appear here when it finishes.
    </p>
  {:else}
    {#each reply.scans as audit (audit.machine)}
      <div class="machine" data-testid="audit-machine">
        <h3>{audit.machine} <span class="when">scanned {finished(audit.finished_at)}</span></h3>
        <ul>
          {#each audit.findings as f (f.check)}
            <li class={STATUS_CLASS[f.status] ?? 'ok'}><span class="check">{f.check}</span> {f.detail}</li>
          {/each}
        </ul>
      </div>
    {/each}
  {/if}
</section>

<style>
  .hint { margin: 0 0 10px; font-size: 13px; color: var(--m60); }
  .next { margin: 0 0 10px; font-size: 13px; color: var(--ok); }
  .muted { margin: 0; font-size: 13px; color: var(--m60); }
  .machine { margin: 0 0 16px; }
  .machine h3 { margin: 0 0 6px; font-size: 14px; }
  .when { font-weight: 400; font-size: 12px; color: var(--m50); }
  ul { list-style: none; margin: 0; padding: 0; }
  li { padding: 4px 0; font-size: 13px; border-bottom: 1px solid var(--line); }
  li:last-child { border-bottom: 0; }
  .check { display: inline-block; min-width: 130px; font-family: var(--mono); }
  li.ok .check { color: var(--ok, #2e7d32); }
  li.warn .check { color: var(--warn, #b26a00); }
  li.fail .check, li.error .check { color: var(--text); font-weight: 700; }
</style>
