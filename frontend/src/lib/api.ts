// The only place that talks to the Root. Same-origin calls, cookie session, CSRF token kept in memory.
import { parseErrorDetail, type ErrorDetail } from './errorBody.ts'
import { refusalMessage } from './machineOffline.ts'
import { parseUpdateResult } from './helperUpdate.ts'
import { parseMachineExtras, type MachineExtras } from './machineDetail.ts'
import { parseGpuCheck, type GpuCheckAnswer } from './gpuCheck.ts'
import { parseAppView, type AppView } from './appInstall.ts'
import { parseMachineImages, type MachineImages } from './images.ts'
import { UnreadableAnswer } from './unreadable.ts'
import { LONG_REQUEST_TIMEOUT_MS, REQUEST_TIMEOUT_MS, TIMEOUT_MESSAGE } from './timeouts.ts'
import { parseSshKeyList } from './sshKeys.ts'
import { parseSshIdentities, type SshIdentitiesAnswer } from './sshIdentities.ts'
import { statsPath } from './stats.ts'
import { parseStatsReply } from './statsParse.ts'
import { parseStorageReply } from './storageParse.ts'
import { parseExternalServices } from './externalServices.ts'
import { parseJoinCommand, parsePeers, parsePending, parseSupported, type JoinCommand, type JoinedMachine, type OsChoice, type PendingMachine } from './share.ts'
import { describeShareError, isHubRefusal } from './shareErrors.ts'
import type { ApproveBody } from './shareDraft.ts'
import type { ShareCpu, ShareOs } from './share.ts'
import { parseInfo, parseMadeToken, parsePeople, parseTokens, type McpInfo, type McpPerson, type McpToken } from './mcp.ts'
import { parseActivity, type ActivityRow } from './mcpActivity.ts'
import type { PersonBody, TokenBody } from './mcpDraft.ts'
import { parseOrigin, type VmOrigin } from './vmOrigin.ts'
import { parseHistoryReply } from './statsHistoryParse.ts'
import { parseLatency, type Latency, type LatencyRange } from './latencyParse.ts'
import { parseNetSeries, type NetSeries, type NetSeriesRange } from './netSeriesParse.ts'
import { parseUsage, parseUsageDaily, type DayCount, type UsageDay, type UsageRange, type UsageReply } from './usageParse.ts'
import { parseTicket } from './terminal.ts'
import type { AuthStatus, BundleOverview, Command, ExternalServiceAction, ExternalServicesReply, HelperUpdateResult, InstallJob, Machine, MachineSettingsPatch, MachineStatsReply, MachineStorageReply, PlanPreview, StatsHistoryReply, ProbeResult, RefusalNumbers, RemoteMachineInfo, SandboxKey, SandboxKeyMade, SandboxLive, SandboxUsageReply, Session, SshKeyList, VerifyResult, WorkloadAction } from './types.ts'

let csrfToken: string | null = null

/** The code of an ApiError for a request that got no answer in time. */
export const TIMEOUT_CODE = 'timeout'

type Method = 'GET' | 'POST' | 'PATCH' | 'DELETE'


export class ApiError extends Error {
  status: number
  code: string
  numbers?: RefusalNumbers
  /** The unchecked JSON body of the refusal, for the routes whose refusals carry more than the Root's usual error object. */
  body: unknown = null

  constructor(status: number, code: string, message: string) {
    super(message)
    this.status = status
    this.code = code
  }
}

/** One request to the Root. Returns the unchecked JSON body (null when there is none). Gives up after `timeoutMs` with the code `timeout`. */
async function send(method: Method, path: string, body?: unknown, timeoutMs = REQUEST_TIMEOUT_MS): Promise<unknown> {
  const controller = new AbortController()
  let timedOut = false
  const timer = setTimeout(() => {
    timedOut = true
    controller.abort()
  }, timeoutMs)
  try {
    return await exchange(method, path, body, controller.signal)
  } catch (error) {
    if (timedOut) throw new ApiError(0, TIMEOUT_CODE, TIMEOUT_MESSAGE)
    throw error
  } finally {
    clearTimeout(timer)
  }
}

async function exchange(method: Method, path: string, body: unknown, signal: AbortSignal, retried = false): Promise<unknown> {
  const headers: Record<string, string> = {}
  if (body !== undefined) headers['Content-Type'] = 'application/json'
  if (method !== 'GET') headers['X-CSRF-Token'] = csrfToken ?? ''
  let response: Response
  try {
    response = await fetch(path, {
      method,
      headers,
      ...(body === undefined ? {} : { body: JSON.stringify(body) }),
      credentials: 'same-origin',
      cache: 'no-store',
      signal,
    })
  } catch {
    throw new ApiError(0, 'unreachable', 'Cannot reach the Root.')
  }
  if (response.status === 204) return null
  const data: unknown = await response.json().catch(() => null)
  // The Root makes a new CSRF token each time it starts, so a panel left open across a restart asks for the new one and tries once more.
  // A refusal the hub gave (a wrong code is also a 403) is final: asking again would use up another try.
  if (response.status === 403 && method !== 'GET' && !retried && !path.startsWith('/api/auth/') && !isHubRefusal(path, data)) {
    await getSession()
    return exchange(method, path, body, signal, true)
  }
  if (!response.ok) {
    const detail = parseErrorDetail(data)
    const refusal = withNumbers(new ApiError(response.status, detail?.code ?? 'error', refusalMessage(detail?.code, detail?.message ?? 'Request failed.')), detail)
    refusal.body = data
    throw refusal
  }
  return data
}

/** One GET to the Root; the answer is the unchecked JSON body, for a caller that reads it with its own parser (securityApi.ts). */
export const getUnchecked = (path: string): Promise<unknown> => send('GET', path)

/** One POST to the Root; the answer is the unchecked JSON body, for a caller that reads it with its own parser (notificationsApi.ts). */
export const postUnchecked = (path: string, body: unknown): Promise<unknown> => send('POST', path, body)

/** A call whose answer has no body (204). */
async function callNoBody(method: Method, path: string, body?: unknown, timeoutMs?: number): Promise<null> {
  await send(method, path, body, timeoutMs)
  return null
}

/** One call to the Root. The caller says what the answer looks like (T); the shape is trusted until a checking parser replaces this cast. */
async function call<T>(method: Method, path: string, body?: unknown, timeoutMs?: number): Promise<T> {
  const data = await send(method, path, body, timeoutMs)
  return data as T
}

const UNITS: Record<string, string> = { ram_mb: 'MB RAM', disk_gb: 'GB disk' }

function withNumbers(error: ApiError, detail: ErrorDetail | undefined): ApiError {
  const unit = detail?.resource ? UNITS[detail.resource] : undefined
  if (detail && unit && detail.needed !== undefined && detail.free !== undefined) {
    error.numbers = { needed: detail.needed, free: detail.free, unit }
  }
  return error
}

/** The signed-in operator's name, or null when not signed in. Also stores the session's CSRF token. */
export async function getSession(): Promise<string | null> {
  try {
    const session = await call<Session>('GET', '/api/session')
    csrfToken = session.csrf_token
    return session.username
  } catch (error) {
    if (error instanceof ApiError && error.status === 401) return null
    throw error
  }
}

export const authStatus = () => call<AuthStatus>('GET', '/api/auth/status')

/** First run: creates the admin login and signs in. */
export async function setupAdmin(username: string, password: string, confirm: string, setupToken: string): Promise<string> {
  const reply = await call<Session>('POST', '/api/auth/setup', { username, password, confirm, setup_token: setupToken })
  csrfToken = reply.csrf_token
  return reply.username
}

export async function login(username: string, password: string): Promise<string> {
  const reply = await call<Session>('POST', '/api/auth/login', { username, password })
  csrfToken = reply.csrf_token
  return reply.username
}

export const signOut = () => callNoBody('POST', '/api/auth/logout')

export const listMachines = async () => (await call<{ machines: Machine[] }>('GET', '/api/machines')).machines

/** What only one machine's own answer carries: helper version, engine, helper folder and port, and where Ruvio stands. */
export const machineExtras = async (id: string): Promise<MachineExtras> => parseMachineExtras(await call<unknown>('GET', `/api/machines/${encodeURIComponent(id)}`))
/** Changes the settings of a machine after it was added. Send only what changes; the parent refuses anything else with its reason. */
// Long: the Root sends the program over SSH and waits for the old one to stop (its own limit is 7 minutes).
export const updateHelper = async (id: string): Promise<HelperUpdateResult> => parseUpdateResult(await call<unknown>('POST', `/api/machines/${encodeURIComponent(id)}/update-helper`, undefined, LONG_REQUEST_TIMEOUT_MS))
export const updateMachineSettings = (id: string, patch: MachineSettingsPatch) => call<unknown>('PATCH', `/api/machines/${encodeURIComponent(id)}/settings`, patch)
export const machineLeave = (id: string, sudoPassword: string) => callNoBody('POST', `/api/machines/${encodeURIComponent(id)}/leave`, { sudo_password: sudoPassword }, LONG_REQUEST_TIMEOUT_MS)
export const removeMachine = (id: string) => callNoBody('DELETE', `/api/machines/${encodeURIComponent(id)}`)

export const createWorkload = (body: Record<string, unknown>) => call<unknown>('POST', '/api/workloads', body)

/** How many of the newest commands the panel asks for. The activity list says so in plain words. */
export const COMMANDS_LIMIT = 15
export const listCommands = async () => (await call<{ commands: Command[] }>('GET', `/api/commands?limit=${COMMANDS_LIMIT}`)).commands

export function workloadAction(machine: string, workload: string, action: WorkloadAction) {
  const body = action === 'delete' ? { confirm: true } : undefined
  return call<unknown>('POST', `/api/machines/${encodeURIComponent(machine)}/workloads/${encodeURIComponent(workload)}/${action}`, body)
}

const externalServicesPath = (machine: string) => `/api/machines/${encodeURIComponent(machine)}/external-services`

/** Existing Docker, Incus and Apple services only; discovery never adopts them into the managed workload list. */
export async function listExternalServices(machine: string): Promise<ExternalServicesReply> {
  try {
    return parseExternalServices(await call<unknown>('GET', externalServicesPath(machine)))
  } catch (error) {
    if (error instanceof UnreadableAnswer) throw new ApiError(502, 'bad_reply', 'The Root gave an answer the panel cannot read.')
    throw error
  }
}

export const externalServiceAction = (machine: string, id: string, action: ExternalServiceAction) =>
  call<{ command: Command }>('POST', `${externalServicesPath(machine)}/${encodeURIComponent(id)}/${action}`)

export const getCommand = async (id: string): Promise<Command> =>
  (await call<{ command: Command }>('GET', `/api/commands/${encodeURIComponent(id)}`)).command

const sshKeysPath = (machine: string, workload: string) => `/api/machines/${encodeURIComponent(machine)}/workloads/${encodeURIComponent(workload)}/ssh-keys`

/** The SSH-keys routes answer with the whole list; an answer in another shape is an error, not an empty list. */
async function sshKeyAnswer(method: Method, path: string, body?: unknown): Promise<SshKeyList> {
  const list = parseSshKeyList(await call<unknown>(method, path, body))
  if (!list) throw new ApiError(502, 'bad_reply', 'The Root gave an answer the panel cannot read.')
  return list
}

export const listSshKeys = (machine: string, workload: string) => sshKeyAnswer('GET', sshKeysPath(machine, workload))
export const addSshKey = (machine: string, workload: string, publicKey: string) => sshKeyAnswer('POST', sshKeysPath(machine, workload), { public_key: publicKey })
/** Asks the helper to set SSH up inside the VM again after it failed. Answers at once with the list; the setup keeps going on the machine. */
export const retrySshSetup = (machine: string, workload: string) => sshKeyAnswer('POST', `${sshKeysPath(machine, workload)}/retry`)
export const removeSshKey = (machine: string, workload: string, keyId: string) => sshKeyAnswer('DELETE', `${sshKeysPath(machine, workload)}/${encodeURIComponent(keyId)}`)

/** The SSH keys stored on the machine's own host account: names and types only, never key material. An answer in another shape is an error, not an empty list. */
export async function sshIdentities(machine: string): Promise<SshIdentitiesAnswer> {
  return parseSshIdentities(await call<unknown>('GET', `/api/machines/${encodeURIComponent(machine)}/ssh-identities`))
}

/** The numbers behind a refusal, when the Root gave them. */
export function refusalText(error: ApiError): string {
  return error.numbers ? `${error.message}: needs ${error.numbers.needed} ${error.numbers.unit}, the best machine has ${error.numbers.free} free.` : error.message
}

const appPath = (machine: string, workload: string) => `/api/machines/${encodeURIComponent(machine)}/workloads/${encodeURIComponent(workload)}/app`

/** The app routes answer with the whole view; an answer in another shape is an error, not an empty view. */
async function appAnswer(method: Method, path: string): Promise<AppView> {
  const data = await call<unknown>(method, path)
  try {
    return parseAppView(data)
  } catch (error) {
    if (error instanceof UnreadableAnswer) throw new ApiError(502, 'bad_reply', 'The Root gave an answer the panel cannot read.')
    throw error
  }
}

export const getWorkloadApp = (machine: string, workload: string) => appAnswer('GET', appPath(machine, workload))
/** Starts the install of the VM's app again after it failed (409 `not_running` for a stopped VM, 409 `no_app` for a VM without one). */
export const retryWorkloadApp = (machine: string, workload: string) => appAnswer('POST', `${appPath(machine, workload)}/retry`)

export const bundleOverview = () => call<BundleOverview>('GET', '/api/bundles')
export const pinBundle = (version: string) => call<unknown>('POST', '/api/bundles/pin', { version })
export const rollbackBundle = () => call<unknown>('POST', '/api/bundles/rollback')
export const installBundle = (machine: string, workload?: string) =>
  call<unknown>('POST', `/api/machines/${encodeURIComponent(machine)}/bundle/install`, workload ? { workload } : {})
/** Ruvio off: the chat stops and its data stays, so turning it on again brings the same data back. */
export const uninstallBundle = (machine: string, workload?: string) =>
  call<unknown>('POST', `/api/machines/${encodeURIComponent(machine)}/bundle/uninstall`, workload ? { workload } : {})
export const chatLink = async (machine: string, workload?: string) =>
  (await call<{ url: string }>('GET', `/api/chat-link?machine=${encodeURIComponent(machine)}${workload ? `&workload=${encodeURIComponent(workload)}` : ''}`)).url


// Long on purpose: these four log in to the other computer over SSH (the Root waits up to 40 s to log in; a fix installs for minutes).
export const remoteProbe = (body: { host: string; port?: number }) => call<ProbeResult>('POST', '/api/remote/probe', body, LONG_REQUEST_TIMEOUT_MS)
export const remoteVerify = (body: Record<string, unknown>) => call<VerifyResult>('POST', '/api/remote/verify', body, LONG_REQUEST_TIMEOUT_MS)
export const remoteFix = (body: Record<string, unknown>) => call<VerifyResult>('POST', '/api/remote/fix', body, LONG_REQUEST_TIMEOUT_MS)
export const parentKey = async () => (await call<{ public_key: string }>('GET', '/api/remote/key')).public_key
export const remotePlan = (body: Record<string, unknown>) => call<PlanPreview>('POST', '/api/remote/plan', body)
export const remoteInstall = (body: Record<string, unknown>) => call<{ id: string }>('POST', '/api/remote/installs', body)
export const remoteInstallProgress = (id: string) => call<InstallJob>('GET', `/api/remote/installs/${encodeURIComponent(id)}`)
export const remoteMachines = async () => (await call<{ machines: RemoteMachineInfo[] }>('GET', '/api/remote/machines')).machines
// Long: the Root logs in over SSH to stop and clear the helper.
export const remoteRemove = (machine: string, body: Record<string, unknown>) => callNoBody('POST', `/api/remote/machines/${encodeURIComponent(machine)}/remove`, body, LONG_REQUEST_TIMEOUT_MS)

/** Asks for a one-use ticket to open the console of a running VM. The socket is opened with it; a new ticket is needed for every connection. */
export async function openTerminal(machine: string, workload: string): Promise<string> {
  const ticket = parseTicket(await call<unknown>('POST', `/api/machines/${encodeURIComponent(machine)}/workloads/${encodeURIComponent(workload)}/terminal`))
  if (!ticket) throw new ApiError(502, 'bad_reply', 'The Root gave no console ticket.')
  return ticket.ticket
}

/** Looks inside one container for the GPU (read-only). Null when the parent's answer is not in the promised shape. */
export async function checkGpu(machine: string, workload: string): Promise<GpuCheckAnswer | null> {
  return parseGpuCheck(await call<unknown>('POST', `/api/machines/${encodeURIComponent(machine)}/workloads/${encodeURIComponent(workload)}/gpu-check`))
}

/** The machine's latest reading (docs/monitor-contract.md). An offline machine answers with state offline and the last reading, or null. */
/** A machine's live reading. Ask `withProcesses` only while the list of programs is on screen. */
export const getMachineStats = async (id: string, withProcesses: boolean): Promise<MachineStatsReply> => parseStatsReply(await call<unknown>('GET', statsPath(id, withProcesses)))

/** The last hour of readings the parent kept for a machine, oldest first, so the charts are full when the page opens. */
/** The machine's storage map (the Storage tab). Never starts a scan. */
export const getMachineStorage = async (id: string): Promise<MachineStorageReply> => parseStorageReply(await call<unknown>('GET', `/api/machines/${encodeURIComponent(id)}/storage`))

/** Asks the machine's helper to scan its disk again; answers like the read. */
export const scanMachineStorage = async (id: string): Promise<MachineStorageReply> => parseStorageReply(await call<unknown>('POST', `/api/machines/${encodeURIComponent(id)}/storage/scan`))

export const getMachineHistory = async (id: string): Promise<StatsHistoryReply> => parseHistoryReply(await call<unknown>('GET', `/api/machines/${encodeURIComponent(id)}/stats/history`))

/** One machine's network speed over 24 hours, 7 days or 30 days, in buckets (a missing bucket has no point). */
export const machineNetworkSeries = async (id: string, range: NetSeriesRange): Promise<NetSeries> => parseNetSeries(await call<unknown>('GET', `/api/machines/${encodeURIComponent(id)}/network/series?range=${range}`))

/** How fast the parent reaches one machine, for a range (1h, 24h or 7d): the summary and the probes. */
export const machineLatency = async (id: string, range: LatencyRange): Promise<Latency> => parseLatency(await call<unknown>('GET', `/api/machines/${encodeURIComponent(id)}/latency?range=${range}`))

/** How much traffic each machine used for a range (today, this month or the last 30 days), in and out, with the peaks. */
export const networkUsage = async (range: UsageRange): Promise<UsageReply> => parseUsage(await call<unknown>('GET', `/api/network/usage?range=${range}`))

/** The network's traffic per day for the last 7 or 30 days. Only days with data come back; the panel fills the rest. */
export const networkUsageDaily = async (days: DayCount): Promise<UsageDay[]> => parseUsageDaily(await call<unknown>('GET', `/api/network/usage/daily?days=${days}`))

/** What the Create VM window may offer for one machine: the parent's catalog joined with what the machine has ready. */
export const getMachineImages = async (id: string): Promise<MachineImages> => parseMachineImages(await call<unknown>('GET', `/api/machines/${encodeURIComponent(id)}/images`))

// The panel's sandbox pages: API keys, the live list, kill and pause, and the usage table. A key's text comes back once,
// from `createSandboxKey`, and never again.
export const listSandboxKeys = async () => (await call<{ keys: SandboxKey[] }>('GET', '/api/sandboxes/keys')).keys
/** `teamName` empty asks for the default team, which the Root makes on demand. */
export const createSandboxKey = (teamName: string) => call<SandboxKeyMade>('POST', '/api/sandboxes/keys', teamName ? { team_name: teamName } : {})
export const revokeSandboxKey = (id: string) => callNoBody('DELETE', `/api/sandboxes/keys/${encodeURIComponent(id)}`)
export const listSandboxes = async () => (await call<{ sandboxes: SandboxLive[] }>('GET', '/api/sandboxes')).sandboxes
export const sandboxAction = (id: string, action: 'kill' | 'pause') => callNoBody('POST', `/api/sandboxes/${encodeURIComponent(id)}/${action}`)
export const sandboxUsage = (days: number) => call<SandboxUsageReply>('GET', `/api/sandboxes/usage?days=${days}`)

// Share a PC: the parent passes the hub's answers through. A refusal comes back as an ApiError whose code is the hub's error word and whose message is plain words.
async function shareCall(method: Method, path: string, body?: unknown): Promise<unknown> {
  try {
    return await call<unknown>(method, `/api/join-share/${path}`, body)
  } catch (error) {
    if (!(error instanceof ApiError)) throw error
    const failure = describeShareError(error.status, error.body)
    throw new ApiError(error.status, failure.code || error.code, failure.text)
  }
}

export const shareSupported = async (): Promise<OsChoice[]> => parseSupported(await shareCall('GET', 'supported'))
export const sharePending = async (): Promise<PendingMachine[]> => parsePending(await shareCall('GET', 'pending'))
export const sharePeers = async (): Promise<JoinedMachine[]> => parsePeers(await shareCall('GET', 'peers'))
export const shareMakeCommand = async (os: ShareOs, cpu: ShareCpu): Promise<JoinCommand> => parseJoinCommand(await shareCall('POST', 'links', { os, cpu }))
export const shareApprove = (id: string, body: ApproveBody) => shareCall('POST', `pending/${encodeURIComponent(id)}/approve`, body)
export const shareRefuse = (id: string) => shareCall('POST', `pending/${encodeURIComponent(id)}/refuse`, {})
export const shareRemovePeer = (name: string) => shareCall('DELETE', `peers/${encodeURIComponent(name)}`)

// AI access (MCP): people, tokens and recent calls. A parent that is too old answers 404 to every one of these.
/** An answer in another shape is an error, not an empty list. */
async function parsedAnswer<T>(method: Method, path: string, parse: (raw: unknown) => T, body?: unknown): Promise<T> {
  try {
    return parse(await call<unknown>(method, path, body))
  } catch (error) {
    if (error instanceof UnreadableAnswer) throw new ApiError(502, 'bad_reply', 'The Root gave an answer the panel cannot read.')
    throw error
  }
}

const personPath = (id: string, tail = '') => `/api/mcp/people/${encodeURIComponent(id)}${tail}`

export const mcpInfo = (): Promise<McpInfo> => parsedAnswer('GET', '/api/mcp/info', parseInfo)
export const mcpPeople = (): Promise<McpPerson[]> => parsedAnswer('GET', '/api/mcp/people', parsePeople)
export const mcpAddPerson = (body: PersonBody) => call<unknown>('POST', '/api/mcp/people', body)
export const mcpEditPerson = (id: string, body: Omit<PersonBody, 'name'>) => call<unknown>('PATCH', personPath(id), body)
export const mcpDisablePerson = (id: string) => call<unknown>('POST', personPath(id, '/disable'), {})
export const mcpEnablePerson = (id: string) => call<unknown>('POST', personPath(id, '/enable'), {})
export const mcpTokens = (): Promise<McpToken[]> => parsedAnswer('GET', '/api/mcp/tokens', parseTokens)
/** The token text comes back in this answer only. */
export const mcpCreateToken = (body: TokenBody): Promise<string> => parsedAnswer('POST', '/api/mcp/tokens', parseMadeToken, body)
export const mcpRevokeToken = (id: string) => call<unknown>('DELETE', `/api/mcp/tokens/${encodeURIComponent(id)}`)
export const mcpActivity = (limit: number): Promise<ActivityRow[]> => parsedAnswer('GET', `/api/mcp/activity?limit=${limit}`, parseActivity)

/** Who made a VM and when, kept by the parent for good (GET .../origin). Null when the parent did not make it or it was made before the record existed. */
export const workloadOrigin = (machine: string, workload: string): Promise<VmOrigin | null> =>
  parsedAnswer('GET', `/api/machines/${encodeURIComponent(machine)}/workloads/${encodeURIComponent(workload)}/origin`, parseOrigin)
