//! Server-side record of upstream dependency failures (#1323).
//!
//! Client-visible error kinds carry fixed public text. The dependency's own
//! error text (Docker, Stripe, an OIDC provider, a credential store) goes only
//! to this log line, after the clone-error redactor strips URL credentials,
//! token-style query values and long opaque tokens.

use std::fmt::Display;

use crate::domain::project_clone::redact;

/// Log a dependency failure whose client-facing error uses fixed text.
pub(crate) fn log_dependency_failure(dependency: &'static str, operation: &str, err: impl Display) {
    let error = redact(&err.to_string());
    tracing::warn!(dependency, operation, error = %error, "upstream dependency call failed");
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::sync::{Arc, Mutex};

    #[derive(Clone)]
    struct BufWriter(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for BufWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("writer lock").extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl tracing_subscriber::fmt::MakeWriter<'_> for BufWriter {
        type Writer = BufWriter;
        fn make_writer(&self) -> Self::Writer {
            self.clone()
        }
    }

    /// Run `f` under a thread-local subscriber and return what it logged.
    pub(crate) fn capture_logs<T>(f: impl FnOnce() -> T) -> (T, String) {
        let buf = Arc::new(Mutex::new(Vec::new()));
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(BufWriter(buf.clone()))
            .with_ansi(false)
            .finish();
        let value = tracing::subscriber::with_default(subscriber, || {
            // A parallel test may have cached the callsite as disabled before this subscriber existed.
            tracing::callsite::rebuild_interest_cache();
            f()
        });
        let logs = String::from_utf8(buf.lock().expect("buf lock").clone()).expect("utf8 logs");
        (value, logs)
    }

    /// A dependency error text with a secret-looking token in a URL query.
    /// Returns `(error_text, host_marker, secret_marker)`.
    pub(crate) fn dependency_error_with_secret() -> (String, &'static str, String) {
        let secret = uuid::Uuid::new_v4().simple().to_string();
        let host = "upstream-1323.example.com";
        (
            format!("error sending request for url (https://{host}/v1/op?token={secret}): connection refused"),
            host,
            secret,
        )
    }
}
