# Security policy

## Supported versions

Security fixes target the latest release on `main`.

## Reporting a vulnerability

Do not open a public issue containing credentials, ciphertext tied to real
projects, or exploit details. Contact the maintainers privately with the
affected version, reproduction steps, impact, and any suggested mitigation.

## Design

Three layers of key material, each with a different lifetime:

| Key | Where it lives | Who can use it |
|---|---|---|
| Identity key (X25519) | The member's own computers | That member only |
| Project data key (32 bytes) | Sealed once per member, stored by the server | Every current member |
| Derived wrapping key | Never stored | Derived per sealing operation |

**Sealing.** Ephemeral X25519 → HKDF-SHA256 → AES-256-GCM. Both the ephemeral
and recipient public keys are bound into the HKDF `info`, so a sealed key cannot
be replayed against a different recipient.

**Content.** AES-256-GCM under the project data key, with the key version bound
into the authenticated data. Relabelling a payload as a different version fails
to verify, so a rotation cannot be undone by editing a header.

The data key is 256 bits of CSPRNG output and is used directly, with no password
stretching, because there is no password to stretch.

## Threat model

Envbyte protects environment-file contents from the storage service and from
disclosure of stored ciphertext. An attacker holding the full database sees
ciphertext, sealed keys they cannot open, and metadata: account identifiers,
project and file names, payload sizes, timestamps, and the audit trail.

That covers a stolen database or backup. It does **not** fully cover an attacker
who controls the running server and changes what it answers. The CLI has to ask
the server which identity key belongs to a colleague and which sealed key is the
project's current one, and neither answer is signed. Such an attacker could:

- answer with a key of their own when someone is invited, or at the next
  rotation, and then read what is encrypted from there on;
- hand a member a project key the attacker made, and read what that member
  pushes under it.

What the CLI does about the first: `envbyte add` and `envbyte rotate` print the
fingerprint of every key they seal to. A folder remembers them, and the CLI
stops and asks when one has changed. It cannot judge a key it has never seen, so
for a project where this matters, compare fingerprints outside Envbyte.
`envbyte identity` shows someone their own. Nothing detects the second yet. If a
server may have been compromised, treat what was pushed since as exposed.

Envbyte also does **not** protect against an attacker who obtains a member's
identity key, their decrypted `.env` files or their process memory. It cannot
recover a lost identity key. An admin can grant access again, but in a project
nobody else is in there is nobody who could, so keep a backup.

## Sessions

A stolen session can do what its owner can, short of reading files, which takes
the identity key as well. What limits it:

- The CLI sends a session only to the server that issued it. The server named in
  a folder's `.envbyte` is compared with it and never trusted, because that file
  can arrive inside somebody else's repository. Redirects are not followed.
- Replacing an account's identity key takes the password, not only a session. It
  is recorded in the audit log of every project the account is in, and mailed to
  its owner. Without this, a thief could put in a key of their own and wait for
  the next rotation to seal every project to it.
- Resetting the password ends every session at once, on every computer.

Invitations are authorization to add a named account to a project, not
credentials for that account. Redeeming one requires an authenticated session
belonging to the invitee and never returns a token, so a forwarded or
intercepted invitation cannot become a login.

Admins can see invitations that have not been used and take them back. There is
at most one open invitation per person, and removing someone closes theirs along
with any they had sent. A rotation closes all of them, because they carry the
key being retired.

A device's MAC address never leaves it. The CLI reads it only to open the oldest
ciphertext format, which was bound to one.

## Revocation and rotation

Removing a member deletes their sealed keys and revokes their device sessions.
It does not, and cannot, unlearn the data key they already opened.

`envbyte rotate` is what retires that key. It mints a new data key,
re-encrypts every stored file under it, and seals it only to current members.
The server applies this in one transaction and rejects it unless it covers
every current member and every stored file, because a partial rotation is worse
than none: a missing grant locks out a colleague, and a file left behind stays
readable with the key being retired.

Rolling back to a version that is still encrypted with a retired key would undo
that, so the server refuses it. The CLI decrypts such a version and pushes it
again under the current key instead.

Grants belonging to former members are deleted at every version. Earlier
versions held by current members are kept, so project history remains readable
to the team.

**Rotate whenever** someone leaves the project, an identity key may have leaked,
or a device is lost.

## Operator requirements

- Terminate TLS at the API and reject cleartext remote traffic.
- Hash account passwords with a memory-hard password hash.
- Store only sealed keys and encrypted payloads; never request, log, or derive a
  plaintext key.
- Use a random JWT secret. Whoever knows it can sign in as any user. The server
  refuses every example value this repository has contained.
- Rate-limit sign-in, registration, join, invitation and refresh endpoints. The
  built-in limits count per address (an IPv6 /64 counts as one) and per account.
  Behind a proxy, set `ENVBYTE_TRUSTED_PROXY_HOPS`, or everyone shares one
  limit. They are kept in the memory of one process, so several replicas need a
  shared limiter in front.
- Keep a limit on what one account may store, or a single one can fill the disk
  for everyone.
- Make one-time tokens single-use, store only their hashes, and expire them.
- Require an authenticated session to redeem an invitation, bound to the invited
  account.
- Reject pushed ciphertext whose key version is not the project's current one.
- Refuse a rotation that does not cover every member and every file.
- Enforce project membership on every environment, key and history operation.
- Keep immutable, secret-free audit events for membership and data mutations.
- Back up the database and routinely test restoration.

## Client guidance

- `~/.envbyte-identity` is as sensitive as an SSH private key. It is written
  `0600` and never transmitted.
- Do not put the identity key into a shell profile such as `~/.zshrc`. Every
  program you start could then read it. Use `envbyte identity import`.
- Treat `.envbyte-logs`, `~/.envbyte-auth` and every `.env*` as sensitive.
  Project initialization adds the ones in the project to `.gitignore`.
- Do not work in a folder whose `.envbyte` names a server you do not know. The
  CLI refuses and sends nothing.
- Confirm a colleague's identity fingerprint out of band when the project
  warrants it. `envbyte add` and `envbyte rotate` print the ones they seal to.
