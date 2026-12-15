// The two calls of the Security page to the parent: GET /api/security/overview and GET /api/security/events. Each answer is read by securityParse.ts.
// A 404 means the parent has no security API yet; that is not an error, it gives null and the page says so. Any other refusal is thrown.
import { ApiError, getUnchecked } from './api.ts'
import { parseEvents, parseOverview } from './securityParse.ts'
import type { EventQuery, EventsPage, SecurityOverview, SecurityRange } from './securityTypes.ts'

export const AUDIT_PATH = '/api/security/audit'
export const OVERVIEW_PATH = '/api/security/overview'
export const EVENTS_PATH = '/api/security/events'
const NOT_FOUND = 404

/** A page-by-page source of security data: the real parent, or the sample data. Null means "no security API here". */
export interface SecuritySource {
  overview: (range: SecurityRange) => Promise<SecurityOverview | null>
  events: (query: EventQuery) => Promise<EventsPage | null>
}

/** The address of the overview for a range. */
export const overviewPath = (range: SecurityRange): string => `${OVERVIEW_PATH}?${new URLSearchParams({ range })}`

/** The address of one page of the log. An empty filter is left out. */
export function eventsPath(query: EventQuery): string {
  const params = new URLSearchParams({ range: query.range })
  if (query.machine !== '') params.set('machine', query.machine)
  if (query.type !== '') params.set('type', query.type)
  if (query.q.trim() !== '') params.set('q', query.q.trim())
  params.set('page', String(query.page))
  params.set('page_size', String(query.page_size))
  return `${EVENTS_PATH}?${params}`
}

/** Runs a call; a 404 answer is "not there" (null), every other failure is passed on. */
async function orMissing<T>(work: () => Promise<T>): Promise<T | null> {
  try {
    return await work()
  } catch (error) {
    if (error instanceof ApiError && error.status === NOT_FOUND) return null
    throw error
  }
}

export const getSecurityOverview = (range: SecurityRange): Promise<SecurityOverview | null> => orMissing(async () => parseOverview(await getUnchecked(overviewPath(range))))

export const getSecurityEvents = (query: EventQuery): Promise<EventsPage | null> => orMissing(async () => parseEvents(await getUnchecked(eventsPath(query))))

/** The real parent. It never touches the sample data. */
export const realSource: SecuritySource = { overview: getSecurityOverview, events: getSecurityEvents }

export interface AuditFinding { check: string; status: 'ok' | 'warn' | 'fail' | 'error'; detail: string }
export interface MachineAudit { machine: string; run_id: number; finished_at: number; findings: AuditFinding[] }

export const auditPath = (machine?: string): string => (machine ? `${AUDIT_PATH}?${new URLSearchParams({ machine })}` : AUDIT_PATH)

export interface AuditReply { interval_hours: number; next_run_at: number | null; scans: MachineAudit[] }

export const getSecurityAudit = async (): Promise<AuditReply | null> => {
  try {
    const answer = (await getUnchecked(auditPath())) as AuditReply | null
    return answer ? { interval_hours: answer.interval_hours ?? 4, next_run_at: answer.next_run_at ?? null, scans: answer.scans ?? [] } : null
  } catch {
    return null
  }
}
