// The SSH keys stored on a machine's host account, as the parent's machine route reports them: names (comments) and key
// types only, never key material. Pure: how the answer is checked before the machine page trusts it.
import { UnreadableAnswer, isFields } from './unreadable.ts'

/** One stored key, stripped to what may be shown: the comment (usually a name or email) and the key type. */
export interface SshIdentity {
  comment: string
  type: string
}

/** GET /api/machines/{id}/ssh-identities: the list, how many, and the file the helper read them from. */
export interface SshIdentitiesAnswer {
  identities: SshIdentity[]
  count: number
  path: string
}

const KEY_BLOB_MARK = 'AAAAC3NzaC1lZDI1NTE5AAAAI'

function identity(value: unknown): SshIdentity {
  if (!isFields(value)) throw new UnreadableAnswer('an ssh identity is not an object')
  if (typeof value.comment !== 'string') throw new UnreadableAnswer('comment is not text')
  if (typeof value.type !== 'string') throw new UnreadableAnswer('type is not text')
  return { comment: value.comment, type: value.type }
}

/** The line shown in the machine page's Keys list: `comment (type)`, or just the type when a key has no comment. */
export const identityLine = (one: SshIdentity): string => (one.comment === '' ? one.type : `${one.comment} (${one.type})`)

/** Reads the parent's ssh-identities answer. Anything that is not the promised shape throws UnreadableAnswer —
 * including an answer that carries a slice of key material, which must never reach the screen. */
export function parseSshIdentities(raw: unknown): SshIdentitiesAnswer {
  if (!isFields(raw)) throw new UnreadableAnswer('the ssh-identities answer is not an object')
  if (!Array.isArray(raw.identities)) throw new UnreadableAnswer('identities is not a list')
  if (typeof raw.count !== 'number' || !Number.isInteger(raw.count) || raw.count < 0) throw new UnreadableAnswer('count is not a whole number')
  if (typeof raw.path !== 'string') throw new UnreadableAnswer('path is not text')
  const parsed = { identities: raw.identities.map(identity), count: raw.count, path: raw.path }
  if (parsed.identities.length !== parsed.count) throw new UnreadableAnswer('count does not match the identities')
  const blobbed = parsed.identities.find((one) => one.comment.includes(KEY_BLOB_MARK) || one.type.includes(KEY_BLOB_MARK))
  if (blobbed !== undefined) throw new UnreadableAnswer('the answer carries key material, so the panel refuses it')
  return parsed
}
