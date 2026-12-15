//! Outgoing email.
//!
//! [`Mailer`] is an enum rather than a trait object: there are exactly three ways to
//! "send" an email, and a `match` makes each one explicit.
//! - `Smtp`: a real SMTP server. Mailpit locally (web inbox at http://localhost:8025),
//!   Amazon SES in production.
//! - `Log`: no SMTP configured; the email is written to the server log.
//! - `Memory`: tests; emails are kept in a list the test can read.

use std::sync::{Arc, Mutex};

use lettre::{
    AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
    message::{Mailbox, header::ContentType},
};

/// A plain-text email.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Email {
    pub to: String,
    pub subject: String,
    pub body: String,
}

#[derive(Debug, thiserror::Error)]
pub enum MailError {
    #[error("invalid address: {0}")]
    Address(#[from] lettre::address::AddressError),
    #[error("could not build email: {0}")]
    Build(#[from] lettre::error::Error),
    #[error("SMTP error: {0}")]
    Smtp(#[from] lettre::transport::smtp::Error),
}

#[derive(Clone)]
pub enum Mailer {
    Smtp {
        transport: AsyncSmtpTransport<Tokio1Executor>,
        from: Mailbox,
    },
    Log,
    /// `Arc<Mutex<..>>`: shared between clones of the mailer (`Arc`), and safely
    /// changeable from several tasks (`Mutex`).
    Memory(Arc<Mutex<Vec<Email>>>),
}

impl Mailer {
    /// SMTP if `smtp_url` is set, otherwise the log.
    pub fn from_config(smtp_url: Option<&str>, from: &str) -> Result<Self, MailError> {
        match smtp_url {
            Some(url) => Ok(Mailer::Smtp {
                transport: AsyncSmtpTransport::<Tokio1Executor>::from_url(url)?.build(),
                from: from.parse()?,
            }),
            None => Ok(Mailer::Log),
        }
    }

    /// A mailer that keeps emails in memory, for tests.
    pub fn memory() -> Self {
        Mailer::Memory(Arc::new(Mutex::new(Vec::new())))
    }

    /// Emails captured by a `Memory` mailer (empty for the others).
    pub fn sent(&self) -> Vec<Email> {
        match self {
            Mailer::Memory(sent) => sent.lock().expect("mailer lock").clone(),
            _ => Vec::new(),
        }
    }

    pub async fn send(&self, email: Email) -> Result<(), MailError> {
        match self {
            Mailer::Smtp { transport, from } => {
                let message = Message::builder()
                    .from(from.clone())
                    .to(email.to.parse()?)
                    .subject(email.subject)
                    .header(ContentType::TEXT_PLAIN)
                    .body(email.body)?;
                transport.send(message).await?;
            }
            Mailer::Log => {
                tracing::info!(
                    to = %email.to,
                    subject = %email.subject,
                    body = %email.body,
                    "email (SMTP_URL not set, so not sent)"
                );
            }
            Mailer::Memory(sent) => sent.lock().expect("mailer lock").push(email),
        }
        Ok(())
    }

    /// Sends without making the caller wait; failures are logged.
    ///
    /// Used where response time must not reveal anything: "forgot password" answers
    /// just as fast whether or not an email was sent.
    pub fn send_in_background(&self, email: Email) {
        let mailer = self.clone();
        tokio::spawn(async move {
            if let Err(e) = mailer.send(email).await {
                tracing::error!(error = %e, "failed to send email");
            }
        });
    }
}
