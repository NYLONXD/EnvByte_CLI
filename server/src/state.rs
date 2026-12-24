use std::{sync::Arc, time::Duration};

use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    config::Config,
    infra::{email::EmailSender, rate_limit::RateLimiter, throttle::Throttle},
    security::PasswordHasher,
};

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: Arc<Config>,
    pub email: Arc<dyn EmailSender>,
    pub passwords: PasswordHasher,
    pub general_limiter: Arc<RateLimiter>,
    pub auth_limiter: Arc<RateLimiter>,
    pub signup_limiter: Arc<RateLimiter>,
    pub accounts: Arc<AccountLimits>,
}

/// Limits per account. Changing address does not get around these.
pub struct AccountLimits {
    /// Wrong passwords, by email address.
    pub failed_logins: Throttle<String>,
    /// Mail that anyone can have sent to an address, by that address.
    pub requested_mail: Throttle<String>,
    pub writes: Throttle<Uuid>,
    pub invitations: Throttle<Uuid>,
}

impl AppState {
    pub fn new(pool: PgPool, config: Config, email: Arc<dyn EmailSender>) -> Self {
        const HOUR: Duration = Duration::from_secs(60 * 60);
        let by_address =
            |limiter: RateLimiter| Arc::new(limiter.trusting_proxy_hops(config.trusted_proxy_hops));
        Self {
            general_limiter: by_address(RateLimiter::per_minute(config.rate_limit_per_minute)),
            auth_limiter: by_address(RateLimiter::per_minute(config.auth_rate_limit_per_minute)),
            signup_limiter: by_address(RateLimiter::per_hour(config.signups_per_hour)),
            accounts: Arc::new(AccountLimits {
                failed_logins: Throttle::new(
                    config.failed_logins_per_account,
                    Duration::from_secs(15 * 60),
                ),
                requested_mail: Throttle::new(5, HOUR),
                writes: Throttle::new(config.writes_per_hour, HOUR),
                invitations: Throttle::new(config.invitations_per_hour, HOUR),
            }),
            passwords: PasswordHasher::default(),
            pool,
            config: Arc::new(config),
            email,
        }
    }
}
