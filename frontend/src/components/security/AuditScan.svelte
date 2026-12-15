<script lang="ts">
  import { getSecurityAudit, type AuditReply, type MachineAudit } from '../../lib/securityApi.ts'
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

  const LABELS: Record<string, string> = {
    disk: 'Disk usage',
    sshd_password: 'SSH password auth',
    sshd_root: 'SSH root login',
    listeners: 'Listening ports',
    updates: 'Pending updates',
    pf_blocklist: 'Firewall ban list',
    reachable: 'Reachable',
    cve_match: 'CVE scan',
    'cve-scope': 'CVE scan scope',
  }
  const labelOf = (check: string) => (check.startsWith('cve:') ? `CVE in ${check.slice(4)}` : LABELS[check] ?? check)
  const worst = (f: MachineAudit) => (f.findings.some((x) => x.status === 'fail' || x.status === 'error') ? 'fail' : f.findings.some((x) => x.status === 'warn') ? 'warn' : 'ok')
  const counts = (f: MachineAudit) => ({
    ok: f.findings.filter((x) => x.status === 'ok').length,
    warn: f.findings.filter((x) => x.status === 'warn').length,
    bad: f.findings.filter((x) => x.status === 'fail' || x.status === 'error').length,
  })
  const finished = (stamp: number) => time.show(new Date(stamp * 1000).toISOString())
</script>

{#if phase === 'loading'}
  <section class="card" data-testid="security-audit"><p class="muted" role="status">Loading audit results…</p></section>
{:else if phase === 'error'}
  <section class="card" data-testid="security-audit"><p class="muted" role="alert">The audit results could not be loaded.</p></section>
{:else if !reply || reply.scans.length === 0}
  <section class="card" data-testid="security-audit">
    <h3>Guardian</h3>
    <p class="muted" role="status">
      Every machine is audited every {reply?.interval_hours ?? intervalHours} hours, read-only.
      The first scan is running now — findings appear here when it finishes.
    </p>
  </section>
{:else}
  <section class="card guardian" data-testid="security-audit-schedule">
    <div class="guard">
      <span class="dot ok" aria-hidden="true"></span>
      <span><strong>Guardian scheduler</strong> — every machine is audited every {reply.interval_hours} hours, read-only.</span>
    </div>
    <div class="guard sub">Next audit: {finished(reply.next_run_at ?? 0)}</div>
  </section>
  <div class="grid">
    {#each reply.scans as audit (audit.machine)}
      {@const state = worst(audit)}
      {@const c = counts(audit)}
      <section class="card machine {state}" data-testid="audit-machine">
        <div class="top">
          <h3>{audit.machine}</h3>
          <span class="badge {state}">{state === 'ok' ? 'all clear' : state === 'warn' ? 'warnings' : 'needs fixing'}</span>
        </div>
        <div class="counts">
          <span class="chip ok">{c.ok} pass</span>
          {#if c.warn}<span class="chip warn">{c.warn} warn</span>{/if}
          {#if c.bad}<span class="chip bad">{c.bad} fix</span>{/if}
        </div>
        <ul>
          {#each audit.findings as f (f.check)}
            <li class={f.status}>
              <span class="check">{labelOf(f.check)}</span>
              <span class="detail">{f.detail}</span>
            </li>
          {/each}
        </ul>
        <p class="when">scanned {finished(audit.finished_at)}</p>
      </section>
    {/each}
  </div>
{/if}

<style>
  .card { padding: 16px; min-width: 0; }
  .muted { margin: 0; font-size: 13px; color: var(--m60); }
  .guard { display: flex; align-items: center; gap: 10px; font-size: 13px; }
  .guard.sub { color: var(--m60); margin-top: 4px; }
  .dot { width: 10px; height: 10px; border-radius: 50%; background: var(--ok); flex: none; }
  .grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(340px, 1fr)); gap: 16px; margin-top: 16px; }
  .top { display: flex; align-items: center; justify-content: space-between; gap: 8px; }
  .machine h3 { margin: 0; font-size: 14px; }
  .badge { font-family: var(--mono); font-size: 11px; padding: 2px 8px; border-radius: 10px; }
  .badge.ok { background: var(--ok-bg); color: var(--ok); }
  .badge.warn { background: var(--warn-bg); color: var(--warn); }
  .badge.fail { background: var(--warn-bg); color: var(--warn); font-weight: 700; }
  .counts { display: flex; gap: 6px; margin: 8px 0; }
  .chip { font-family: var(--mono); font-size: 11px; padding: 2px 8px; border-radius: 10px; background: var(--surface-2, var(--surface)); color: var(--m60); }
  .chip.ok { color: var(--ok); }
  .chip.warn { color: var(--warn); }
  .chip.bad { color: var(--text); font-weight: 700; }
  ul { list-style: none; margin: 0; padding: 0; }
  li { display: flex; align-items: baseline; gap: 10px; padding: 5px 0; font-size: 13px; border-bottom: 1px solid var(--line); }
  li:last-child { border-bottom: 0; }
  .check { flex: none; min-width: 140px; font-family: var(--mono); font-size: 12px; }
  li.ok .check { color: var(--ok); }
  li.warn .check { color: var(--warn); }
  li.fail .check, li.error .check { color: var(--text); font-weight: 700; }
  .detail { color: var(--m60); min-width: 0; }
  .when { margin: 8px 0 0; font-size: 11px; color: var(--m50); font-family: var(--mono); }
</style>
