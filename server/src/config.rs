use std::{env, net::SocketAddr, str::FromStr};

#[derive(Clone, Debug)]
pub struct Config {
    pub environment: String,
    pub bind_addr: SocketAddr,
    pub database_url: String,
    pub jwt_secret: String,
    pub jwt_issuer: String,
    pub access_token_ttl_seconds: i64,
    pub refresh_token_ttl_days: i64,
    pub invite_ttl_hours: i64,
    pub email_verification_ttl_hours: i64,
    pub password_reset_ttl_minutes: i64,
    pub database_max_connections: u32,
    pub public_cli_url: String,
    pub rate_limit_per_minute: u32,
    pub auth_rate_limit_per_minute: u32,
    pub signups_per_hour: u32,
    pub failed_logins_per_account: u32,
    pub writes_per_hour: u32,
    pub invitations_per_hour: u32,
    pub max_projects_per_owner: i64,
    pub max_storage_bytes_per_owner: i64,
    pub trusted_proxy_hops: usize,
    pub email: EmailConfig,
}

/// Signing secrets that appear in this public repository or did once. Anyone
/// can look them up, and whoever knows the secret can sign in as any user.
const PUBLISHED_SECRETS: [&str; 3] = [
    "local-development-secret-change-before-production",
    "replace-with-at-least-32-random-characters",
    "test-secret-that-is-at-least-thirty-two-characters",
];

#[derive(Clone, Debug)]
pub enum EmailConfig {
    Log,
    Smtp {
        host: String,
        port: u16,
        username: String,
        password: String,
        from: String,
    },
}

impl Config {
    pub fn from_env() -> Result<Self, String> {
        let environment = env::var("ENVBYTE_ENV").unwrap_or_else(|_| "development".to_string());
        let database_url = required("DATABASE_URL")?;
        let jwt_secret = required("ENVBYTE_JWT_SECRET")?;
        validate_jwt_secret(&jwt_secret)?;
        let email = match env::var("ENVBYTE_EMAIL_MODE")
            .unwrap_or_else(|_| "log".to_string())
            .as_str()
        {
            "log" => EmailConfig::Log,
            "smtp" => EmailConfig::Smtp {
                host: required("SMTP_HOST")?,
                port: parse("SMTP_PORT", 587)?,
                username: required("SMTP_USERNAME")?,
                password: required("SMTP_PASSWORD")?,
                from: required("SMTP_FROM")?,
            },
            value => return Err(format!("Unsupported ENVBYTE_EMAIL_MODE: {value}")),
        };
        if environment == "production" && matches!(email, EmailConfig::Log) {
            return Err("ENVBYTE_EMAIL_MODE=log is forbidden in production".to_string());
        }
        Ok(Self {
            environment,
            bind_addr: parse("ENVBYTE_BIND", SocketAddr::from(([0, 0, 0, 0], 3030)))?,
            database_url,
            jwt_secret,
            jwt_issuer: env::var("ENVBYTE_JWT_ISSUER").unwrap_or_else(|_| "envbyte".to_string()),
            access_token_ttl_seconds: parse("ENVBYTE_ACCESS_TTL_SECONDS", 3600)?,
            refresh_token_ttl_days: parse("ENVBYTE_REFRESH_TTL_DAYS", 30)?,
            invite_ttl_hours: parse("ENVBYTE_INVITE_TTL_HOURS", 24)?,
            email_verification_ttl_hours: parse("ENVBYTE_EMAIL_VERIFICATION_TTL_HOURS", 2)?,
            password_reset_ttl_minutes: parse("ENVBYTE_PASSWORD_RESET_TTL_MINUTES", 30)?,
            database_max_connections: parse("DATABASE_MAX_CONNECTIONS", 20)?,
            public_cli_url: optional("ENVBYTE_PUBLIC_CLI_URL")
                .unwrap_or_else(|| "https://envbyte.trackedge.in".to_string()),
            rate_limit_per_minute: parse("ENVBYTE_RATE_LIMIT_PER_MINUTE", 300)?,
            auth_rate_limit_per_minute: parse("ENVBYTE_AUTH_RATE_LIMIT_PER_MINUTE", 20)?,
            signups_per_hour: parse("ENVBYTE_SIGNUPS_PER_HOUR", 20)?,
            failed_logins_per_account: parse("ENVBYTE_FAILED_LOGINS_PER_ACCOUNT", 20)?,
            writes_per_hour: parse("ENVBYTE_WRITES_PER_HOUR", 300)?,
            invitations_per_hour: parse("ENVBYTE_INVITATIONS_PER_HOUR", 30)?,
            max_projects_per_owner: parse("ENVBYTE_MAX_PROJECTS", 100)?,
            max_storage_bytes_per_owner: parse::<u32>("ENVBYTE_MAX_STORAGE_MB", 20)
                .map(|megabytes| i64::from(megabytes) * 1024 * 1024)?,
            trusted_proxy_hops: parse("ENVBYTE_TRUSTED_PROXY_HOPS", 0)?,
            email,
        })
    }
}

fn validate_jwt_secret(secret: &str) -> Result<(), String> {
    const HOW: &str = "Generate one with `openssl rand -hex 32`";
    if PUBLISHED_SECRETS.contains(&secret.trim()) {
        return Err(format!(
            "ENVBYTE_JWT_SECRET is an example value from the Envbyte repository. Anyone could \
             use it to sign in as any of your users. {HOW}"
        ));
    }
    if secret.len() < 32 {
        return Err(format!(
            "ENVBYTE_JWT_SECRET must be at least 32 characters. {HOW}"
        ));
    }
    Ok(())
}

fn required(name: &str) -> Result<String, String> {
    optional(name).ok_or_else(|| format!("Missing required environment variable {name}"))
}

/// Set but empty counts as missing: that is what a blank line in `.env` or
/// Compose passes on.
fn optional(name: &str) -> Option<String> {
    env::var(name).ok().filter(|value| !value.trim().is_empty())
}

fn parse<T>(name: &str, default: T) -> Result<T, String>
where
    T: FromStr,
    T::Err: std::fmt::Display,
{
    match optional(name) {
        Some(value) => value.parse().map_err(|e| format!("Invalid {name}: {e}")),
        None => Ok(default),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_signing_secrets_anyone_can_look_up() {
        for secret in PUBLISHED_SECRETS {
            assert!(validate_jwt_secret(secret).is_err(), "accepted {secret}");
        }
        assert!(validate_jwt_secret("too-short").is_err());
        assert!(validate_jwt_secret("").is_err());
        assert!(validate_jwt_secret(&crate::security::random_token(32)).is_ok());
    }

    #[test]
    fn a_blank_setting_counts_as_not_set() {
        // Names of its own, so that no other test can be reading them.
        std::env::set_var("ENVBYTE_TEST_BLANK", " ");
        std::env::set_var("ENVBYTE_TEST_LIMIT", "50");
        assert!(required("ENVBYTE_TEST_BLANK").is_err());
        assert_eq!(parse("ENVBYTE_TEST_BLANK", 20), Ok(20));
        assert_eq!(parse("ENVBYTE_TEST_LIMIT", 20), Ok(50));
        assert!(parse("ENVBYTE_TEST_LIMIT", false).is_err());
    }

    /// Whatever the repository ships as a setting must never start a server.
    #[test]
    fn the_shipped_configuration_holds_no_usable_secret() {
        for file in [
            include_str!("../../docker-compose.yml"),
            include_str!("../../.env.example"),
        ] {
            for line in file.lines().filter(|line| line.contains("JWT_SECRET")) {
                for word in line.split(|c: char| !(c.is_ascii_alphanumeric() || "-_".contains(c))) {
                    assert!(
                        word.len() < 32 || validate_jwt_secret(word).is_err(),
                        "{word} would be accepted"
                    );
                }
            }
        }
    }
}
