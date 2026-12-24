<img src="web/public/logo.svg" width="88" alt="Envbyte logo">

# Envbyte

**[envbyte.trackedge.in](https://envbyte.trackedge.in)** · [Docs](https://envbyte.trackedge.in/docs)

Envbyte is an end-to-end encrypted `.env` manager for teams. It gives environment files versioned history, rollback, invitations, roles and an audit trail, without any secret ever reaching the server and without anyone having to send a key to anyone.

Envbyte was previously called **Greenbyte**. If you used it under that name,
install `envbyte` and run any command: your identity key is copied, and your
sign-in and project links are moved, to their new names automatically. Then
uninstall the old binary with `cargo uninstall greenbyte`.

This repository contains the complete application:

- A Rust CLI that encrypts, decrypts, pushes, pulls, versions, and restores `.env*` files.
- A Rust/Axum API for authentication, projects, membership, synchronization, and audit events.
- PostgreSQL storage, automatic SQL migrations, Docker packaging, and CI checks.
- The website at envbyte.trackedge.in and the install scripts it serves.

## Install

macOS and Linux:

```bash
curl -fsSL https://envbyte.trackedge.in/install.sh | sh
```

On a Mac you can instead download
[envbyte.pkg](https://github.com/NYLONXD/EnvByte_CLI/releases/latest/download/envbyte.pkg)
and double-click it. It installs `envbyte` into `/usr/local/bin` for Apple
silicon and Intel Macs alike, and asks for your password to do so.

Windows (Command Prompt or PowerShell):

```powershell
msiexec /i https://github.com/NYLONXD/EnvByte_CLI/releases/latest/download/envbyte.msi
```

That opens the installer for
[envbyte.msi](https://github.com/NYLONXD/EnvByte_CLI/releases/latest/download/envbyte.msi),
which you can also download and double-click. It installs for your user only,
into `%LOCALAPPDATA%\Programs\Envbyte`, adds that folder to your PATH, and is
removed from Settings > Apps. To install without the installer window:

```powershell
powershell -c "irm https://envbyte.trackedge.in/install.ps1 | iex"
```

None of the Windows options or the scripts need admin rights. The install scripts download the release for
your platform from GitHub and check it against its published SHA-256 before
installing. To build from source instead (Rust 1.88+):

```bash
cargo install envbyte
```

Then run `envbyte register`. The CLI uses the hosted server at
`https://api.envbyte.trackedge.in` unless `ENVBYTE_SERVER` says otherwise.

## How it works

```text
.env  ──>  CLI  ──>  AES-256-GCM  ──>  API  ──>  PostgreSQL
            │
            └── project key, sealed to each member's identity key
```

Every member has an **identity key** (X25519) that never leaves their device.
Every project has a **data key** that encrypts its `.env` files. The data key is
sealed once per member, to their identity key, and the sealed copies are what
the server stores. The server can open none of them.

Nothing secret is ever shared by hand. Inviting a colleague seals the project
key to them in the same step; they run `envbyte init` and can read the files.

Because the project key is stored as per-member copies rather than one shared
passphrase, it can be **rotated**. Removing someone and running
`envbyte rotate` mints a new key, re-encrypts every file under it, and seals
it only to the people who remain — so the copy the departing member already had
opens nothing new.

## Features

- End-to-end encryption: the server stores ciphertext and sealed keys, never plaintext or an openable key
- Per-member key wrapping — no master key to copy into chat or a password manager
- One-command key rotation for offboarding, applied all-or-nothing
- Project names are unique per account, so two teams can both have a `backend`
- Signup, email verification, sign-in, rotating refresh sessions, password reset
- Owner, admin, member and viewer roles
- Expiring, single-use invitations that are not credentials, cannot be forwarded and can be taken back
- A sign-in that only ever goes to the server that issued it, whatever a cloned folder asks for
- A warning when a teammate's identity key changed, before anything is sealed to the new one
- Versioned history, local snapshots, and rollback on either side
- Retry-safe idempotent pushes
- Per-project audit log, including who pulled
- Rate limits, per-account limits, request limits, structured JSON logs, health probes
- Non-root, read-only API container

## Prerequisites

Install the following before starting:

- [Rust and Cargo](https://rustup.rs/) with a current stable toolchain
- Docker Engine or Docker Desktop with Docker Compose
- Git

Confirm the tools are available:

```bash
rustc --version
cargo --version
docker --version
docker compose version
```

## Run the complete project locally

All commands below are run from the repository root.

### 1. Configure local secrets

```bash
echo "POSTGRES_PASSWORD=$(openssl rand -hex 24)" >> .env
echo "ENVBYTE_JWT_SECRET=$(openssl rand -hex 32)" >> .env
```

On Windows, run this in Git Bash. There are no default values, and the API refuses the ones this repository used to ship: anyone who knows the JWT secret can sign in as any user. The `.env` file is ignored by Git. [`.env.example`](.env.example) lists the other settings.

If PostgreSQL was previously started with another password, either keep that original password in `.env` or intentionally recreate the local database volume. Recreating the volume permanently deletes its local Envbyte data.

### 2. Start PostgreSQL and the API

```bash
docker compose up --build -d
```

Wait until both services are healthy:

```bash
docker compose ps
curl http://localhost:3030/health/live
curl http://localhost:3030/health/ready
```

Expected health responses are `{"status":"ok"}` and `{"status":"ready"}`. Database migrations run automatically when the API starts.

Follow backend logs with:

```bash
docker compose logs -f api
```

### 3. Build or install the CLI

Run it directly during development:

```bash
cargo run -p envbyte -- --help
```

Or install the `envbyte` command using any method from [Install](#install),
or from this checkout:

```bash
cargo install --path cli --locked
```

Prebuilt binaries for Linux (gnu and musl, x86_64 and aarch64), macOS (Intel
and Apple Silicon) and Windows are attached to every
[GitHub release](https://github.com/NYLONXD/EnvByte_CLI/releases), each with a
`.sha256` file to verify against.

The CLI talks to the hosted server at `https://api.envbyte.trackedge.in` by
default, so a fresh install needs no configuration. To use the local API
started above instead, point it at localhost:

```bash
export ENVBYTE_SERVER=http://localhost:3030
```

### 4. Register an account

```bash
envbyte register
```

Local development uses `ENVBYTE_EMAIL_MODE=log`, so verification, reset, and invitation tokens are printed to the API logs instead of being emailed:

```bash
docker compose logs api
```

Copy the requested token from the logs and paste it into the CLI prompt. Production mode rejects log-based email delivery and requires SMTP.

If the token is lost or expires before you use it, run `envbyte verify`. It
asks for the email and password you registered with, sends a new token, and
finishes signing you in. An unverified registration whose token expired no
longer holds its email or username, so registering again also works.

If the CLI was not installed, replace `envbyte` in any example with:

```bash
cargo run -p envbyte --
```

For example, `envbyte status` becomes `cargo run -p envbyte -- status`.

### 5. Create and synchronize a project

Run these commands inside the application directory containing your `.env` file:

```bash
envbyte create my-application
envbyte status
envbyte push --file .env --message "initial configuration"
envbyte logs --remote
```

`envbyte create` mints the project key and seals it to your identity. There is
nothing to write down and nothing to store in a password manager — the sealed
copy lives on the server and only your device can open it.

Your identity key is created when you register, at `~/.envbyte-identity`. Treat
it like an SSH private key, and keep a backup. If you lose it, an admin can
grant you access again, but in a project nobody else is in there is nobody who
could. If it leaks, run `envbyte identity replace` and rotate the project key.

Pull the current encrypted version back to disk:

```bash
envbyte pull --file .env
```

Envbyte asks before replacing an existing file. Use `--force` only for intentional non-interactive replacement:

```bash
envbyte pull --file .env --force
```

### 6. Invite a teammate

The project owner runs:

```bash
envbyte add teammate@example.com
envbyte members
```

The teammate retrieves the invitation token from their email, or from API logs in local mode, then signs in and joins:

```bash
envbyte register   # or `envbyte login` for an existing account
envbyte init
```

`envbyte init` takes no project name: the invitation identifies the project.

Joining is performed as the signed-in account, and the server accepts the token only from the account it was issued to. An invitation is therefore not a credential: forwarding the email to somebody else gives them nothing, and the response contains no login tokens.

The project key was sealed to the teammate's identity when they were invited, so
they can `envbyte pull` immediately. Nothing is sent out of band.

If `envbyte add` reports that the account has no identity key, they have not
signed in with a current CLI yet. One `envbyte login` publishes it.

`envbyte members` also lists who was invited and has not joined yet. Changed
your mind? `envbyte remove <user-id>` takes an invitation back.

Manage roles and membership with:

```bash
envbyte members
envbyte role <user-id> <admin|member|viewer>
envbyte remove <user-id>
envbyte audit
```

### 7. Offboard someone

Removing a member deletes their sealed key on the server, revokes their
sessions, and closes any invitation they were sent or had sent to others. They
may still have kept the key they already opened. Rotating is what makes that
copy worthless:

```bash
envbyte remove <user-id>
envbyte rotate
```

`envbyte rotate` shows exactly what will happen before asking to proceed: the
version it moves to, the fingerprint of everyone who receives the new key, and
how many files will be re-encrypted. It refuses to start if any remaining member
has no identity key to seal to, rather than silently locking them out.

If someone's identity key is not the one this folder last sealed to, it shows
both fingerprints and asks. That is normal after they replaced their key, and it
is also what a stolen account looks like, so check with them first.

The server applies a rotation in one transaction and rejects it unless it covers
every current member and every stored file — a half-applied rotation is worse
than none. Afterwards, a client still holding the retired key gets a clear error
on push instead of overwriting a file the team can no longer read.

Everyone else runs `envbyte pull` to pick up the new key. Project history
stays readable: members keep their older key versions for reading the past.

A rotation also closes invitations nobody has used yet, because they carry the
retired key. It lists them so you can invite those people again.

Use `envbyte rotate -y` to skip the prompt in a script. It still stops if an
identity key changed.

### 8. Use a second computer

Your projects are sealed to the identity key on your first computer, so the
second one needs a copy of it. On the first:

```bash
envbyte identity export
```

On the second, `envbyte login` notices that the key is missing and asks for it.
To do it later instead, run `envbyte identity import`. Then copy the project's
`.envbyte` file into the same folder there and run `envbyte pull`.

If the first computer is gone, run `envbyte identity replace` on the new one. It
asks for your password and makes a new key. You get an email about it, and it
shows in the audit log of each of your projects. An admin of each project then
runs `envbyte rotate` to let you back in.

## CLI command reference

```text
Account
  envbyte register                        create an account
  envbyte verify                          resend the verification token and finish signing up
  envbyte login                           sign in; offers to import your key on a second computer
  envbyte logout                          sign out on this machine
  envbyte whoami                          show the signed-in account
  envbyte reset-password                  set a new password and sign out everywhere

Identity
  envbyte identity                        show this device's key and whether it is published
  envbyte identity publish                publish this device's key, if the account has none
  envbyte identity export                 print the secret key, for another computer
  envbyte identity import                 use the key exported from another computer
  envbyte identity replace                replace the account's key (needs re-granting)

Projects
  envbyte create <project>                start a project here
  envbyte init [project]                  join a project you were invited to
  envbyte projects                        list projects you can reach

Syncing
  envbyte push [-m <message>] [-f <file>] encrypt and upload a .env file
  envbyte pull [-f <file>] [--force]      download and decrypt
  envbyte commit <message>                take an encrypted local snapshot
  envbyte logs [--file <output>]          list local snapshots
  envbyte logs --remote                   show the project's server-side history
  envbyte rollback --local <id>           restore from a local snapshot
  envbyte rollback --address <commit>     roll the server back to a commit

Collaboration
  envbyte add <email>                     invite, sealing the project key to them
  envbyte members                         list members, roles, keys held and open invitations
  envbyte role <user-id> <role>           set admin, member or viewer
  envbyte remove <user-id>                revoke access, or take an invitation back
  envbyte rotate [-y]                     retire the project key and issue a new one

Inspection
  envbyte status                          what this directory is linked to
  envbyte audit                           the project's security audit log
```

## Architecture

| Component | Technology | Responsibility |
|---|---|---|
| CLI | Rust, Tokio, Reqwest | Encryption, local state, snapshots, and user commands |
| API | Rust, Axum | Authentication, authorization, projects, versions, and audits |
| Database | PostgreSQL 16 | Users, memberships, encrypted versions, sessions, and events |
| Deployment | Docker Compose | Local API and database orchestration |

### Project layout

Both crates are laid out as vertical slices: one folder per capability, so
adding a feature means adding a folder rather than growing a shared file.

```text
cli/src/
  cli.rs          the command surface and dispatch
  commands/       one module per command group, thin over core
  core/           crypto, API client, on-disk state - no terminal I/O
  ui/             every prompt, spinner and line of output
server/src/
  app.rs          the whole URL surface, in one readable place
  features/       accounts, projects, members, keys, env_files, audit, health
  security/       sessions, passwords, tokens, permission checks
  db/             row types and the audit recorder
  infra/          email delivery and rate limiting
  migrations/     database schema
web/              envbyte.trackedge.in: Vite + React + Tailwind + GSAP,
  public/         served as-is, including install.sh and install.ps1
packaging/        npm packages, the Windows (msi/) and macOS (macos/)
                  installers, and the Homebrew, Scoop and winget recipes
```

[`packaging/README.md`](packaging/README.md) covers cutting a release and
setting up each install channel.

[`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) explains the layering rules, what
belongs in each file, how to add a feature, and walks through key rotation end
to end. [`docs/API_CONTRACT.md`](docs/API_CONTRACT.md) is the endpoint
reference.

## Local files

| Path | Purpose | Protection |
|---|---|---|
| `.envbyte` | Which project the folder is linked to. Holds no key and no token | Atomic write; mode `0600` on Unix |
| `.envbyte-logs` | Encrypted local snapshots | Atomic write; mode `0600` on Unix |
| `~/.envbyte-auth` | Global login session | Atomic write; mode `0600` on Unix |
| `~/.envbyte-identity` | This device's identity key | Atomic write; mode `0600` on Unix |
| `.env*` | Decrypted environment files | Atomic write; mode `0600` on Unix |

Project initialization adds `.envbyte`, `.envbyte-logs`, `.env`, and `.env.*` to the application directory's `.gitignore`.

## Configuration

### CLI

| Variable | Default | Description |
|---|---|---|
| `ENVBYTE_SERVER` | `https://api.envbyte.trackedge.in` | API URL; non-local servers must use HTTPS |
| `ENVBYTE_IDENTITY_KEY` | unset | Identity secret key, instead of a file on disk |
| `ENVBYTE_IDENTITY_FILE` | `~/.envbyte-identity` | Where the identity key is stored |
| `ENVBYTE_MASTER_KEY` | unset | Only for reading snapshots written before key wrapping |

A sign-in belongs to the server that issued it and is never sent to another one.
A folder whose `.envbyte` names a different server is refused, because that file
can arrive with someone else's code. To work with a second server, sign in to it
with `ENVBYTE_SERVER` set.

CI runners are not supported yet: a runner has no way to sign in by itself. Keep
the CI's own secrets in the CI's secret store for now.

### API behind a reverse proxy

The API rate-limits by client IP. Behind a proxy or load balancer (Render,
Fly, Heroku, nginx), every connection arrives from the proxy, so all users
would share one limit. Set `ENVBYTE_TRUSTED_PROXY_HOPS` to the number of
proxies in front of the API — `1` for Render — and the client address is read
from `X-Forwarded-For` instead. Leave it at the default `0` when clients
connect directly, because the header is then client-controlled.

Every push declares which project key version it encrypted under, and the server
rejects anything but the current one. A client that missed a rotation fails
immediately with a message naming both versions, instead of replacing the file
with a payload the rest of the team cannot read.

### Backend

The Compose stack reads the settings in [`.env.example`](.env.example) from `.env`. All backend settings, including token lifetimes and the limits on each account, are documented in [`server/README.md`](server/README.md).

## Tests and quality checks

Start PostgreSQL and run the complete suite against it, with the password Compose uses:

```bash
docker compose up -d postgres
PASSWORD=$(sed -n 's/^POSTGRES_PASSWORD=//p' .env | tail -n 1)
DATABASE_URL="postgres://envbyte:$PASSWORD@localhost:5432/envbyte" \
  cargo test --workspace --locked
```

Do not leave `DATABASE_URL` out. The tests create and drop databases on the
server it names, and without it they read it from `.env`, which may name a
production one.

The integration suite uses isolated temporary databases and tests registration, verification, authorization boundaries, project creation, invitation and joining, idempotent encrypted pushes, history, and collaborator pulls. `server/tests/security.rs` holds one test for each security problem that was found and fixed.

Run the remaining checks with:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo build --workspace --release --locked
cargo deny check
docker compose config --quiet
```

And for the website and install scripts:

```bash
cd web && npm ci && npm run build   # type-checks, then builds to web/dist
npm run dev                         # local preview with hot reload
shellcheck -s sh public/install.sh
```

## Stop or restart the project

Stop the containers while retaining PostgreSQL data:

```bash
docker compose down
```

Start them again:

```bash
docker compose up -d
```

Restart only the API:

```bash
docker compose restart api
```

## Troubleshooting

### API is not reachable

```bash
docker compose ps
docker compose logs --tail=200 api
curl http://localhost:3030/health/ready
```

### PostgreSQL password authentication fails

The password stored inside an existing PostgreSQL volume may differ from the current `.env`. Restore the password that was used when the volume was first created. Delete and recreate the volume only when losing local data is acceptable.

### Docker reports no space left on device

Inspect Docker usage first:

```bash
docker system df
```

Unused build cache can be removed with `docker builder prune`, but review what Docker plans to remove before confirming.

## Production deployment

Before exposing Envbyte publicly:

- Use HTTPS through a trusted reverse proxy or load balancer.
- Set `ENVBYTE_ENV=production`.
- Configure `ENVBYTE_EMAIL_MODE=smtp` and real SMTP credentials.
- Generate strong, unique database and JWT secrets and inject them from a secret manager.
- Set `ENVBYTE_TRUSTED_PROXY_HOPS` to the number of proxies in front of the API.
- Check that the storage and sign-up limits in [`server/README.md`](server/README.md) suit your team.
- Use a restricted production PostgreSQL role and tested encrypted backups.
- Add edge-level distributed rate limiting for multiple API replicas.
- Send structured logs and health signals to centralized monitoring.
- Regularly test restore, token rotation, access removal, and incident-response procedures.

See [`SECURITY.md`](SECURITY.md) for the threat model and security reporting guidance.

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE), at your
option — the Rust ecosystem default. Change it before the first public release
if you want different terms for the server.
