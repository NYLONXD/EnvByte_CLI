# Envbyte API contract

This document describes the server interface consumed by the CLI. All request and response bodies are JSON. Remote deployments must use HTTPS.

## Common behavior

- Authenticated endpoints accept `Authorization: Bearer <token>`.
- Errors use an appropriate HTTP status and `{ "error": "safe message" }` or `{ "message": "safe message" }`.
- The server must enforce account and project authorization rather than trusting client-supplied IDs.
- Unknown JSON fields should be ignored to preserve forward compatibility.
- IDs are opaque strings.
- Going over a limit returns `429` with `Retry-After`. Requests are limited per address, changes per account; [`server/README.md`](../server/README.md) lists the limits. `503` means the server is busy with other sign-ins and the request can simply be repeated.
- `401` outside `/auth` means the session is no longer accepted, and the client has to sign in again.

## Authentication

### `POST /auth/signup`

Request: `{ "username", "email", "password" }`. Creates an unverified account, emails a single-use verification token, and returns `{ "verification_required": true, "email" }`.

### `POST /auth/verify-email`

Request: `{ "email", "token" }`. Consumes the verification token and returns the authentication response.

### `POST /auth/login`

Request: `{ "email", "password" }`. Wrong passwords are counted per account wherever they come from, and too many return `429`. Resetting the password clears the count.

Login and email verification return `{ "token", "refresh_token", "user_id", "username", "email" }`.

### `POST /auth/refresh`

Request: `{ "refresh_token" }`. Atomically revokes the presented refresh token and returns a new authentication response with a rotated refresh token.

### `POST /auth/logout`

Request: `{ "refresh_token" }`. Revokes the refresh session. The operation is idempotent.

### `POST /auth/forgot-password`

Request: `{ "email" }`. Always returns a generic success response and emails a single-use reset token when a verified account exists.

### `POST /auth/reset-password`

Request: `{ "email", "token", "password" }`. Consumes the reset token, replaces the password hash, and ends every session of the account at once: refresh tokens are revoked, and access tokens issued before are refused.

### `GET /users/me`

Returns `{ "id", "username", "email", "public_key" }`. `public_key` is `null`
until the client publishes one.

### `PUT /users/me/key`

Authenticated. Request: `{ "public_key", "password" }` - a base64 32-byte X25519
key, and the account's password if it replaces another key. Publishes the
caller's identity public key so collaborators can seal project keys to it. The
key is public by design.

Replacing a key is the most valuable thing a stolen session could do, because
the next rotation seals every project to it. So without `password` a different
key is refused with `409`, a wrong password returns `400`, and a replacement is
recorded in the audit log of every project the account is in and mailed to its
owner. Clients older than 0.6 send no password and so can only publish the first
key.

Replacing it does not revoke existing grants, which were sealed to the previous
key; an admin re-grants afterwards.

Returns `{ "ok": true, "changed": <bool>, "replaced_existing": <bool> }`, the
last only if something changed.

## Projects

### `POST /projects`

Authenticated. Request: `{ "name", "wrapped_key" }`, where `wrapped_key` is the
project data key sealed to the creator's own identity key. The server stores it
opaquely and cannot open it.

Returns `{ "project_id", "key_version", "soft_token" }`. New projects start at
key version 1.

Project names are unique **per owner**, not across the installation. A duplicate
under the same owner returns `409 Conflict`; the same name under a different
owner is accepted. `409` is also the answer once the caller owns as many projects
as the server allows.

### `GET /projects`

Authenticated. Returns the caller's projects as
`{ "id", "name", "owner_username", "role", "key_version" }`. `owner_username` is
required to display a name unambiguously, since names are scoped per owner.

### `POST /projects/join`

Authenticated. Request: `{ "ott", "refresher_token" }`. Atomically consumes the
OTT, closes any other open invitation the caller has for the project, and returns
`{ "project_id", "project_name", "owner_username", "key_version", "soft_token" }`.

`refresher_token` (64 characters) and `soft_token` are kept for clients older
than 0.6 and are not used for anything. Those clients may also send
`mac_address`, which is ignored and not stored.

The project is identified by the invitation alone. It must not be named in the
path: doing so made project names a globally probeable namespace, and nothing
about joining requires the caller to know the name in advance.

An invitation proves that its holder was invited, never that they are the invitee, so this endpoint must reject a caller whose session belongs to any account other than the one named on the invitation, and must never return account credentials. A forwarded or intercepted invitation therefore grants nothing on its own.

### `POST /projects/{project_id}/collaborators/lookup`

Owner/admin operation. Request: `{ "email" }`. Returns
`{ "user_id", "username", "public_key" }` so the inviting admin can seal the
project key to the invitee.

`404` if no verified account has that address; `409` if the account exists but
has published no identity key. Restricted to project admins, who could already
learn whether an address is registered by attempting the invite itself.

### `POST /projects/{project_id}/collaborators`

Owner/admin operation. Request: `{ "email", "wrapped_key", "key_version" }`,
where `wrapped_key` is the project's **current** data key sealed to the invitee's
published identity key, and `key_version` says which version that was. If the
project has been rotated since, the invitation is refused with `409`. Clients
older than 0.6 omit `key_version` and skip this check.

The invitation and the key grant are written in one transaction: an invitee who
can join but cannot decrypt is a worse outcome than a failed invite. A new
invitation replaces any earlier one to the same person. Returns
`{ "ok": true, "expires_in_hours" }`.

### `GET /projects/{project_id}/invitations`

Owner/admin operation. Returns the invitations that could still be used, as
`{ "user_id", "username", "email", "invited_by", "created_at", "expires_at" }`.

### `GET /projects/{project_id}/collaborators`

Returns members with `user_id`, `username`, `email`, `role`, `public_key`, the
highest `key_version` they hold, and `joined_at`. An admin needs `public_key` to
re-seal the data key during a rotation, and `key_version` to see who would be
left behind.

### `GET /projects/{project_id}/collaborators/{user_id}/grants`

Owner/admin operation. Returns
`{ "key_versions", "current_key_version", "holds_current_key" }` for one member.

### `PATCH /projects/{project_id}/collaborators/{user_id}`

Owner/admin operation with `{ "role": "admin|member|viewer" }`. Only owners can grant or revoke the admin role.

### `DELETE /projects/{project_id}/collaborators/{user_id}`

Owner/admin operation. Removes membership, deletes every sealed key held by that
user for the project, and revokes their project device sessions. It also closes
every open invitation that was sent to them or by them, since each is a way back
in. Owners cannot be removed through this endpoint.

Returns `{ "ok": true, "rotation_required": true, "invitations_revoked", "detail" }`,
where `invitations_revoked` lists the addresses they had invited. Removal cannot
unlearn a data key the member already opened, so the response always points at a
rotation.

For someone who was invited and has not joined, it takes the invitation back and
returns `{ "ok": true, "rotation_required": false, "invitation_revoked": true }`:
they never held a key. `404` if the user is neither a member nor invited.

## Project keys

### `GET /projects/{project_id}/keys`

Authenticated project-member operation. Returns every grant the **caller** holds
as `[{ "key_version", "wrapped_key" }]`, oldest first. All versions are
returned, not just the current one, so history and rolled-back files written
under a retired key stay readable to members who were present at the time.

`404` if the caller holds no grant - they are a member whose key was never
sealed to them, and an admin must re-grant.

The server must never return a grant belonging to another user.

### `POST /projects/{project_id}/key-rotations`

Owner/admin operation. Request:

```json
{
  "grants": [{ "user_id": "...", "wrapped_key": "greenbyte:wrap:v1:..." }],
  "files":  [{ "filename": ".env", "content": "greenbyte:v3:...", "base_commit_id": "..." }]
}
```

Applied in a single transaction, and rejected with `400` unless it covers
**every** current member and no one else, and **every** stored file and no
others. A partial rotation is worse than none: a missing grant locks out a
colleague, and a file left on the old key stays readable to whoever the rotation
was meant to shut out.

Each file's `base_commit_id` names the commit the client decrypted. If a push
has moved the file on since, the rotation is rejected with `409 Conflict`
rather than silently replacing that push; run it again. Clients older than 0.5
omit the field and skip this check.

On success it increments the project's `key_version`, inserts the new grants,
deletes every grant belonging to a non-member at every version, writes a new
version of each file at the new key version, and records an audit event.
Open invitations are closed, because they carry the retired key.
Returns `{ "key_version", "members_granted", "files_reencrypted",
"grants_revoked", "invitations_revoked", "files": [{ "filename", "commit_id" }] }`.
`invitations_revoked` lists the addresses to invite again, and `files` names the
commit each file now sits at.

The request may be up to 20 MiB, and a rotation may take a project's owner to
twice the usual storage limit.

Earlier key versions held by current members are retained, so history stays
readable to the team.

## Environment files

### `POST /users/me/env`

Authenticated. Request:

```json
{
  "project_id": "opaque-project-id",
  "commit_id": "client-generated-uuid",
  "filename": ".env.production",
  "content": "greenbyte:v3:<base64-envelope>",
  "message": "rotate database password",
  "key_version": 2,
  "base_commit_id": "commit-id-this-edit-started-from"
}
```

Validate write permission and filename, then atomically create a remote
history entry. Returns `{ "commit_id", "key_version" }`.

A new file has to be called `.env`, or `.env` followed by `.`, `-` or `_` and a
suffix of letters, digits, `.`, `-` and `_`. Teammates write it into their own
folders, so this keeps out paths, Envbyte's own `.envbyte`, and names a terminal
or Windows would misread. `content` may be up to 2 MiB, which is about 1 MB
before encryption. `message` must not contain control characters. Each of these
returns `400`.

`409` is returned when the project's owner has no storage left. Every version
ever pushed counts.

`key_version` must equal the project's current version; a mismatch is rejected
with `409 Conflict` naming both. Because the server cannot decrypt, this is the
only defence against a client that missed a rotation replacing the current
version with a payload the rest of the team can no longer read.

`commit_id` makes pushes idempotent. Repeating an identical request with the same ID returns the existing commit; reusing the ID with different content or metadata returns `409 Conflict`.

`base_commit_id` is the file's commit as the client last saw it - from a pull,
or from its own last push - or `null` when the client believes the file is new.
If it is not the file's current commit, the push is rejected and nothing is
written:

```json
{ "error": "...", "code": "stale_base", "current_commit_id": "..." }
```

The client then fetches the current version, merges on its own side (the server
cannot read either version) and pushes again with `base_commit_id` set to
`current_commit_id`. The check runs under the file's row lock, so of two pushes
from the same base exactly one succeeds. A request without the field at all,
from a client older than 0.5, skips the check and keeps last-write-wins.

### `GET /users/me/env?project_id={project_id}`

Authenticated project-member operation. Returns an array of
`{ "filename", "content", "key_version", "commit_id" }` for that project only.
Never return files from another project owned by the same user. `commit_id` is
what the client sends back as `base_commit_id` when it pushes an edit.

`key_version` tells the client which of its held keys to use - a rolled-back
file may sit on an older version than the project's current one.

## Rollback

### `POST /projects/{project_id}/rollback`

Authenticated writer operation. Request: `{ "commit_id" }`. Verify that the commit belongs to the same project, atomically make it current, and retain an audit event.

A commit encrypted with a retired project key is refused with `409`: making it
current would put the file back within reach of whoever that key was retired to
shut out. The client decrypts it and pushes it again under the current key.

### `GET /projects/{project_id}/commits`

Authenticated project-member operation. Returns up to 500 newest entries containing `commit_id`, `filename`, `message`,
`author`, `key_version`, and `created_at`.

### `GET /projects/{project_id}/commits/{commit_id}`

Authenticated writer operation. Returns one stored version, current or not, as
`{ "filename", "content", "key_version", "commit_id" }`: the version both sides
of a conflicting edit started from, which a three-way merge needs. Writers can
already roll back to any version and pull it, so this exposes nothing new;
viewers get `403`. `404` if the commit is not in this project.

### `GET /projects/{project_id}/audit`

Owner/admin operation returning the newest 500 changes and the newest 500 pulls, newest first. A person's pulls from one project are recorded at most once an hour. Audit metadata must never contain ciphertext, tokens, key material, or
plaintext secrets. It records identifiers and the shape of a change: filenames,
key versions, roles, and counts.

## Required production controls

The backend implementation is in `server/`. Production operators must provide TLS termination, SMTP credentials, database backups, secret rotation, centralized metrics/logging, and an external distributed rate limiter when running more than one API replica.
