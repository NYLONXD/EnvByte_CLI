use async_trait::async_trait;
use lettre::{
    message::Mailbox, transport::smtp::authentication::Credentials, Address, AsyncSmtpTransport,
    AsyncTransport, Message, Tokio1Executor,
};

use crate::config::EmailConfig;

#[async_trait]
pub trait EmailSender: Send + Sync {
    async fn send_verification(&self, recipient: &str, token: &str) -> Result<(), String>;

    async fn send_password_reset(&self, recipient: &str, token: &str) -> Result<(), String>;

    async fn send_invitation(&self, invitation: Invitation<'_>) -> Result<(), String>;

    /// Tells someone their identity key was replaced. They may be the only
    /// one who can know that it was not them.
    async fn send_key_replaced(&self, recipient: &str, fingerprint: &str) -> Result<(), String>;
}

pub struct Invitation<'a> {
    pub recipient: &'a str,
    pub inviter: &'a str,
    pub project: &'a str,
    pub token: &'a str,
    pub cli_url: &'a str,
    pub expires_in_hours: i64,
}

pub fn build_sender(config: &EmailConfig) -> Result<std::sync::Arc<dyn EmailSender>, String> {
    match config {
        EmailConfig::Log => Ok(std::sync::Arc::new(LogEmailSender)),
        EmailConfig::Smtp {
            host,
            port,
            username,
            password,
            from,
        } => {
            let transport = AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(host)
                .map_err(|e| format!("Invalid SMTP configuration: {e}"))?
                .port(*port)
                .credentials(Credentials::new(username.clone(), password.clone()))
                .build();
            let from = from
                .parse::<Mailbox>()
                .map_err(|e| format!("Invalid SMTP_FROM: {e}"))?;
            Ok(std::sync::Arc::new(SmtpEmailSender { transport, from }))
        }
    }
}

struct LogEmailSender;

#[async_trait]
impl EmailSender for LogEmailSender {
    async fn send_verification(&self, recipient: &str, token: &str) -> Result<(), String> {
        tracing::warn!(
            recipient,
            token,
            "development email verification token; never use log email mode in production"
        );
        Ok(())
    }

    async fn send_password_reset(&self, recipient: &str, token: &str) -> Result<(), String> {
        tracing::warn!(
            recipient,
            token,
            "development password reset token; never use log email mode in production"
        );
        Ok(())
    }

    async fn send_invitation(&self, invitation: Invitation<'_>) -> Result<(), String> {
        tracing::warn!(
            recipient = invitation.recipient,
            inviter = invitation.inviter,
            project = invitation.project,
            token = invitation.token,
            "development invitation token; never use log email mode in production"
        );
        Ok(())
    }

    async fn send_key_replaced(&self, recipient: &str, fingerprint: &str) -> Result<(), String> {
        tracing::warn!(recipient, fingerprint, "identity key replaced");
        Ok(())
    }
}

struct SmtpEmailSender {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    from: Mailbox,
}

impl SmtpEmailSender {
    async fn deliver(&self, recipient: &str, subject: &str, body: String) -> Result<(), String> {
        let message = Message::builder()
            .from(self.from.clone())
            .to(Mailbox::new(None, parse_recipient(recipient)?))
            .subject(subject)
            .body(body)
            .map_err(|e| format!("Could not build \"{subject}\": {e}"))?;
        self.transport
            .send(message)
            .await
            .map_err(|e| format!("Could not send \"{subject}\": {e}"))?;
        Ok(())
    }
}

/// Reads a bare address and nothing else. A `Mailbox` also accepts a display
/// name, and `ceo@example.com <other@example.net>` would go to the second one.
fn parse_recipient(recipient: &str) -> Result<Address, String> {
    recipient
        .parse()
        .map_err(|e| format!("Invalid recipient address: {e}"))
}

#[async_trait]
impl EmailSender for SmtpEmailSender {
    async fn send_verification(&self, recipient: &str, token: &str) -> Result<(), String> {
        self.deliver(
            recipient,
            "Verify your Envbyte email",
            format!(
                "Enter this one-time token in the Envbyte CLI to verify your email:\n\n\
                 {token}\n\n\
                 This token expires soon and can be used once."
            ),
        )
        .await
    }

    async fn send_password_reset(&self, recipient: &str, token: &str) -> Result<(), String> {
        self.deliver(
            recipient,
            "Reset your Envbyte password",
            format!(
                "Enter this one-time token in the Envbyte CLI to reset your password:\n\n\
                 {token}\n\n\
                 If you did not request this, ignore this email."
            ),
        )
        .await
    }

    async fn send_invitation(&self, invitation: Invitation<'_>) -> Result<(), String> {
        let Invitation {
            recipient,
            inviter,
            project,
            token,
            cli_url,
            expires_in_hours,
        } = invitation;
        self.deliver(
            recipient,
            &format!("Envbyte invitation to {project}"),
            format!(
                "{inviter} invited you to the Envbyte project '{project}'.\n\n\
                 In the folder where you want its files:\n\n\
                 1. Sign in with `envbyte login`. To install the CLI, see {cli_url}\n\
                 2. Run `envbyte init` and paste this one-time token:\n\n\
                 {token}\n\n\
                 It expires in {expires_in_hours} hours, works once, and only for your account.\n\n\
                 Not expecting this? Ignore this email and nothing happens."
            ),
        )
        .await
    }

    async fn send_key_replaced(&self, recipient: &str, fingerprint: &str) -> Result<(), String> {
        self.deliver(
            recipient,
            "Your Envbyte identity key was replaced",
            format!(
                "The identity key of your Envbyte account was just replaced. The new one is\n\n\
                 {fingerprint}\n\n\
                 If that was you, there is nothing to do here.\n\n\
                 If it was not, someone knows your password:\n\n\
                 1. Run `envbyte reset-password`, which also signs out every device.\n\
                 2. Run `envbyte identity replace` to put in a key of your own.\n\
                 3. Tell the admins of your projects not to run `envbyte rotate` until you have."
            ),
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mail_only_goes_to_a_bare_address() {
        assert!(parse_recipient("dev@example.com").is_ok());
        for value in [
            "ceo@example.com <other@example.net>",
            "Dev <dev@example.com>",
            "dev@example.com, other@example.net",
            "dev@example.com\r\nBcc: other@example.net",
        ] {
            assert!(parse_recipient(value).is_err(), "accepted {value:?}");
        }
    }
}
