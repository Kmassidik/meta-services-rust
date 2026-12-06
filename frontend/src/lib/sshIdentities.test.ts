import { describe, expect, test } from 'bun:test'
import { identityLine, parseSshIdentities } from './sshIdentities.ts'

const answer = {
  identities: [
    { comment: 'k.massidik@gmail.com', type: 'ssh-ed25519' },
    { comment: 'clawd-vm@tencent -> office-mac', type: 'ssh-ed25519' },
  ],
  count: 2,
  path: '/Users/x/.ssh/authorized_keys',
}

describe('reading the answer', () => {
  test('a good answer is read as it is', () => {
    expect(parseSshIdentities(answer)).toEqual(answer)
  })

  test('a key with no comment keeps its empty comment', () => {
    const parsed = parseSshIdentities({ identities: [{ comment: '', type: 'ssh-rsa' }], count: 1, path: '/root/.ssh/authorized_keys' })
    expect(parsed.identities[0]).toEqual({ comment: '', type: 'ssh-rsa' })
  })

  test('an empty machine is a real answer, not an error', () => {
    expect(parseSshIdentities({ identities: [], count: 0, path: '/Users/x/.ssh/authorized_keys' })).toEqual({
      identities: [],
      count: 0,
      path: '/Users/x/.ssh/authorized_keys',
    })
  })

  test('a missing or wrong count is not an answer', () => {
    expect(() => parseSshIdentities({ identities: answer.identities, path: answer.path })).toThrow()
    expect(() => parseSshIdentities({ ...answer, count: 1.5 })).toThrow()
    expect(() => parseSshIdentities({ ...answer, count: -1 })).toThrow()
    expect(() => parseSshIdentities({ ...answer, count: 'two' })).toThrow()
  })

  test('a count that disagrees with the list is not an answer', () => {
    expect(() => parseSshIdentities({ ...answer, count: 3 })).toThrow()
  })

  test('identities that is not a list is not an answer', () => {
    expect(() => parseSshIdentities({ ...answer, identities: 'many' })).toThrow()
    expect(() => parseSshIdentities({ ...answer, identities: [{ comment: 'a', type: 'ssh-ed25519' }, 'junk'] })).toThrow()
    expect(() => parseSshIdentities({ identities: [{ type: 'ssh-ed25519' }], count: 1, path: 'p' })).toThrow()
    expect(() => parseSshIdentities({ identities: [{ comment: 7, type: 'ssh-ed25519' }], count: 1, path: 'p' })).toThrow()
  })

  test('a path that is not text is not an answer', () => {
    expect(() => parseSshIdentities({ ...answer, path: 1 })).toThrow()
  })

  test('nothing at all is not an answer', () => {
    expect(() => parseSshIdentities(null)).toThrow()
    expect(() => parseSshIdentities('no')).toThrow()
  })
})

describe('key material never reaches the screen', () => {
  const blob = 'AAAAC3NzaC1lZDI1NTE5AAAAIExampleBlobMaterial'

  test('a comment carrying a piece of the key blob is refused outright', () => {
    expect(() => parseSshIdentities({ identities: [{ comment: `me ${blob}`, type: 'ssh-ed25519' }], count: 1, path: 'p' })).toThrow()
  })

  test('a type carrying a piece of the key blob is refused outright', () => {
    expect(() => parseSshIdentities({ identities: [{ comment: 'me', type: blob }], count: 1, path: 'p' })).toThrow()
  })
})

describe('the line a person reads', () => {
  test('a comment with its type in brackets', () => {
    expect(identityLine({ comment: 'k.massidik@gmail.com', type: 'ssh-ed25519' })).toBe('k.massidik@gmail.com (ssh-ed25519)')
  })

  test('a key without a comment shows just the type', () => {
    expect(identityLine({ comment: '', type: 'ssh-rsa' })).toBe('ssh-rsa')
  })
})
