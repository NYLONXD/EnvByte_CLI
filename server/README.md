# Envbyte API server

The server is a zero-knowledge coordination service for the Envbyte CLI. It stores ciphertext, per-member sealed project keys it cannot open, project membership, authentication state, immutable versions, and audit metadata. It never receives an openable key or decrypted environment content. [`../SECURITY.md`](../SECURITY.md) says what that protects against and what it does not.

See [`../docs/ARCHITECTURE.md`](../docs/ARCHITECTURE.md) for the module layout and how to add a feature.

## Local development

From the repository root:

```bash
echo "POSTGRES_PASSWORD=$(openssl rand -hex 24)" >> .env
echo "ENVBYTE_JWT_SECRET=$(openssl rand -hex 32)" >> .env
docker compose up --build -d
docker compose logs -f api
```

The API listens on `http://localhost:3030` and PostgreSQL is bound to loopback port `5432`. Database migrations run automatically during startup.

In local `ENVBYTE_EMAIL_MODE=log`, invitation tokens appear in API logs. This mode is rejected when `ENVBYTE_ENV=production`.

## Configuration

| Variable | Required/default | Purpose |
|---|---|---|
| `DATABASE_URL` | required | PostgreSQL connection string |
| `ENVBYTE_JWT_SECRET` | required, minimum 32 chars | HS256 signing secret. Example values from this repository are refused |
| `ENVBYTE_ENV` | `development` | Set to `production` in deployments |
| `ENVBYTE_BIND` | `0.0.0.0:3030` | Listen address |
| `ENVBYTE_JWT_ISSUER` | `envbyte` | Required JWT issuer |
| `ENVBYTE_ACCESS_TTL_SECONDS` | `3600` | Access-token lifetime |
| `ENVBYTE_REFRESH_TTL_DAYS` | `30` | Refresh-session lifetime |
| `ENVBYTE_INVITE_TTL_HOURS` | `24` | Invitation lifetime |
| `ENVBYTE_EMAIL_VERIFICATION_TTL_HOURS` | `2` | Account verification lifetime |
| `ENVBYTE_PASSWORD_RESET_TTL_MINUTES` | `30` | Password reset lifetime |
| `DATABASE_MAX_CONNECTIONS` | `20` | SQL connection pool size |
| `ENVBYTE_PUBLIC_CLI_URL` | `https://envbyte.trackedge.in` | Where invitation emails send people for the CLI |
| `ENVBYTE_TRUSTED_PROXY_HOPS` | `0` | Proxies in front of the API, so that limits see the client's address |
| `ENVBYTE_RATE_LIMIT_PER_MINUTE` | `300` | Requests per address and minute |
| `ENVBYTE_AUTH_RATE_LIMIT_PER_MINUTE` | `20` | Sign-in and other `/auth` requests per address and minute |
| `ENVBYTE_SIGNUPS_PER_HOUR` | `20` | New accounts per address and hour |
| `ENVBYTE_FAILED_LOGINS_PER_ACCOUNT` | `20` | Wrong passwords per account in 15 minutes, wherever they come from |
| `ENVBYTE_WRITES_PER_HOUR` | `300` | Changes per account and hour |
| `ENVBYTE_INVITATIONS_PER_HOUR` | `30` | Invitations per account and hour |
| `ENVBYTE_MAX_PROJECTS` | `100` | Projects one account may own |
| `ENVBYTE_MAX_STORAGE_MB` | `20` | What all versions in one owner's projects may take up together |
| `ENVBYTE_EMAIL_MODE` | `log` | `log` or `smtp` |
| `SMTP_HOST`, `SMTP_PORT` | SMTP mode | SMTP endpoint |
| `SMTP_USERNAME`, `SMTP_PASSWORD` | SMTP mode | SMTP credentials |
| `SMTP_FROM` | SMTP mode | Invitation sender mailbox |
| `RUST_LOG` | server defaults | Tracing filter |

An address is one IPv4 address or one IPv6 /64. The limits are kept in memory, so
a restart clears them and each replica counts for itself. With Compose, set them
in `.env`.

To check `ENVBYTE_TRUSTED_PROXY_HOPS`, set `RUST_LOG=envbyte_server=debug`, make
a request from your own machine and look for "request from" in the log. It should
name your public address, not your proxy's. Too low a number puts everyone under
one limit, and too high a number lets clients choose their own address.

Every version ever pushed counts towards the storage limit. A rotation may use
up to twice the limit, so a full project never stands in the way of shutting
someone out.

## Production deployment

- Terminate HTTPS at a trusted reverse proxy or managed load balancer.
- Set `ENVBYTE_ENV=production` and use SMTP mode.
- Inject database, JWT, and SMTP credentials from a secret manager.
- Use a PostgreSQL role restricted to the Envbyte database.
- Back up PostgreSQL and continuously test restoration.
- Rotate the JWT secret through a controlled session-invalidating deployment.
- Put a distributed rate limiter at the edge for multi-replica deployments.
- Export container logs and health probes to the platform's monitoring system.
- Keep the API container non-root and read-only, as configured in Compose.

## Tests

```bash
docker compose up -d postgres
PASSWORD=$(sed -n 's/^POSTGRES_PASSWORD=//p' .env | tail -n 1)
DATABASE_URL="postgres://envbyte:$PASSWORD@localhost:5432/envbyte" \
  cargo test --workspace --locked
```

Do not leave `DATABASE_URL` out. The tests create and drop databases on the
server it names, and without it they read it from `.env`, which may name a
production one.

The SQLx integration test creates and drops isolated test databases. The configured PostgreSQL test role therefore needs `CREATEDB`; do not grant that permission to the production application role.
