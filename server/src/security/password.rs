//! Account password hashing.
//!
//! Argon2id with the crate defaults: memory-hard, so a stolen `users` table
//! does not become a fast offline guessing target.

use std::{sync::Arc, time::Duration};

use argon2::{
    password_hash::{rand_core::OsRng, PasswordHash, SaltString},
    Argon2, PasswordHasher as _, PasswordVerifier,
};
use tokio::sync::Semaphore;
use zeroize::Zeroizing;

use crate::error::ApiError;

/// How many hashes run at once. Each takes about 19 MiB, so without a bound a
/// burst of sign-ins could use up the memory of a small server and take it
/// down for everyone.
const CONCURRENT_HASHES: usize = 4;

/// How long a sign-in waits for its turn before it is told to come back.
const LONGEST_WAIT: Duration = Duration::from_secs(10);

/// Hashes and checks passwords, a few at a time and off the async threads.
#[derive(Clone)]
pub struct PasswordHasher {
    slots: Arc<Semaphore>,
}

impl Default for PasswordHasher {
    fn default() -> Self {
        Self {
            slots: Arc::new(Semaphore::new(CONCURRENT_HASHES)),
        }
    }
}

impl PasswordHasher {
    pub async fn hash(&self, password: Zeroizing<String>) -> Result<String, ApiError> {
        self.run(move || hash_password(&password)).await?
    }

    /// Without a hash to check against, does the same work and answers no, so
    /// that the time taken does not reveal which accounts exist.
    pub async fn verify(
        &self,
        password: Zeroizing<String>,
        encoded: Option<String>,
    ) -> Result<bool, ApiError> {
        self.run(move || match encoded {
            Some(encoded) => verify_password(&password, &encoded),
            None => {
                verify_password(&password, dummy_password_hash());
                false
            }
        })
        .await
    }

    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, ApiError> {
        let slot = tokio::time::timeout(LONGEST_WAIT, self.slots.clone().acquire_owned())
            .await
            .map_err(|_| ApiError::Busy)?
            .map_err(|_| ApiError::Internal)?;
        tokio::task::spawn_blocking(move || {
            // Held by the work rather than the request: hanging up does not
            // stop a hash that has started, so it must not free the slot.
            let _slot = slot;
            work()
        })
        .await
        .map_err(|error| {
            tracing::error!(%error, "password worker failed");
            ApiError::Internal
        })
    }
}

fn hash_password(password: &str) -> Result<String, ApiError> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|error| {
            tracing::error!(%error, "password hashing failed");
            ApiError::Internal
        })
}

fn verify_password(password: &str, encoded: &str) -> bool {
    PasswordHash::new(encoded)
        .ok()
        .and_then(|hash| {
            Argon2::default()
                .verify_password(password.as_bytes(), &hash)
                .ok()
        })
        .is_some()
}

fn dummy_password_hash() -> &'static str {
    static DUMMY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DUMMY
        .get_or_init(|| hash_password("not-a-real-password-value").expect("static password hashes"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret(value: &str) -> Zeroizing<String> {
        Zeroizing::new(value.to_string())
    }

    #[tokio::test]
    async fn verifies_only_the_original_password() {
        let passwords = PasswordHasher::default();
        let encoded = passwords
            .hash(secret("correct horse battery staple"))
            .await
            .unwrap();
        for (password, hash, expected) in [
            ("correct horse battery staple", Some(encoded.as_str()), true),
            ("wrong", Some(encoded.as_str()), false),
            ("correct horse battery staple", Some("not-a-hash"), false),
            ("not-a-real-password-value", None, false),
        ] {
            let verified = passwords
                .verify(secret(password), hash.map(String::from))
                .await
                .unwrap();
            assert_eq!(verified, expected, "{password} against {hash:?}");
        }
    }

    #[tokio::test]
    async fn only_a_few_hashes_run_at_once() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let passwords = PasswordHasher::default();
        let running = Arc::new(AtomicUsize::new(0));
        let most = Arc::new(AtomicUsize::new(0));
        let tasks: Vec<_> = (0..CONCURRENT_HASHES * 5)
            .map(|_| {
                let (passwords, running, most) = (passwords.clone(), running.clone(), most.clone());
                tokio::spawn(async move {
                    passwords
                        .run(move || {
                            most.fetch_max(
                                running.fetch_add(1, Ordering::SeqCst) + 1,
                                Ordering::SeqCst,
                            );
                            std::thread::sleep(Duration::from_millis(10));
                            running.fetch_sub(1, Ordering::SeqCst);
                        })
                        .await
                        .unwrap();
                })
            })
            .collect();
        for task in tasks {
            task.await.unwrap();
        }
        assert!(most.load(Ordering::SeqCst) <= CONCURRENT_HASHES);
    }
}
