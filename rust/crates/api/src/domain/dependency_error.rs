//! Server-side record of upstream dependency failures (#1323).
//!
//! Client-visible error kinds carry fixed public text. The dependency's own
//! error text (Docker, Stripe, an OIDC provider, a credential store) goes only
//! to this log line, after [`redact_dependency_error`] strips secrets.

use std::fmt::Display;
use std::sync::LazyLock;

use regex::Regex;

use crate::domain::project_clone::redact;

/// Log a dependency failure whose client-facing error uses fixed text.
pub(crate) fn log_dependency_failure(dependency: &'static str, operation: &str, err: impl Display) {
    let error = redact_dependency_error(&err.to_string());
    tracing::warn!(dependency, operation, error = %error, "upstream dependency call failed");
}

/// Strip secrets from dependency error text before it is logged.
///
/// Adds Stripe keys, `Bearer`/`Basic` authorization values and secret
/// key-value pairs (`=` or `:` forms) to what the clone redactor already covers
/// (URL userinfo, token query values, git provider tokens, long opaque runs).
pub(crate) fn redact_dependency_error(raw: &str) -> String {
    static STRIPE_KEY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\b(?:sk|rk)_(?:test|live)_[A-Za-z0-9]+|\bwhsec_[A-Za-z0-9]+")
            .expect("dependency-redaction Stripe key regex must compile")
    });
    // The credential must contain a non-letter so ordinary prose ("basic authentication") survives.
    static AUTH_SCHEME: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(bearer|basic)(\s+)[A-Za-z0-9._~+/=-]*[0-9._~+/=-][A-Za-z0-9._~+/=-]*")
            .expect("dependency-redaction authorization regex must compile")
    });
    static SECRET_PAIR: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?i)\b((?:client_|access_|refresh_)?(?:password|passwd|pwd|secret|token|api[_-]?key))("?\s*[=:]\s*"?)[^\s&"',;]+"#,
        )
        .expect("dependency-redaction key-value regex must compile")
    });
    let s = STRIPE_KEY.replace_all(raw, "[REDACTED]");
    let s = AUTH_SCHEME.replace_all(&s, "$1$2[REDACTED]");
    let s = SECRET_PAIR.replace_all(&s, "$1$2[REDACTED]");
    redact(&s).into_string()
}

#[cfg(test)]
mod tests {
    use super::redact_dependency_error;

    /// Random secret body so no literal secret lives in the source.
    fn secret() -> String {
        uuid::Uuid::new_v4().simple().to_string()[..20].to_string()
    }

    #[test]
    fn redacts_each_secret_shape() {
        let s = secret();
        let cases = [
            ("stripe secret key", format!("Invalid API Key provided: sk_test_{s}")),
            ("stripe live key", format!("key sk_live_{s} expired")),
            ("stripe restricted key", format!("rk_live_{s} lacks permission")),
            ("stripe webhook secret", format!("signing with whsec_{s} failed")),
            ("bearer header", format!("Authorization: Bearer {s}.x")),
            ("basic header", format!("authorization: Basic {s}==")),
            ("password pair", format!("host=db.internal port=5432 password={s} dbname=forge")),
            ("pwd pair", format!("Server=db;Pwd={s};")),
            ("secret colon pair", format!("client_secret: {s}")),
            ("token json pair", format!(r#"{{"token":"{s}"}}"#)),
            ("api_key pair", format!("api_key={s}")),
            ("postgres userinfo", format!("connect postgres://forge:{s}@db.internal:5432/forge failed")),
            ("https userinfo", format!("GET https://bot:{s}@registry.example.com/v2/ failed")),
        ];
        for (label, raw) in cases {
            let out = redact_dependency_error(&raw);
            assert!(!out.contains(&s), "{label}: secret marker must be redacted");
            assert!(out.contains("[REDACTED]") || !out.contains('@'), "{label}: must show a redaction");
        }
    }

    #[test]
    fn keeps_ordinary_text() {
        let raw = "Docker daemon at /var/run/docker.sock refused basic authentication: connection refused (os error 111); password authentication failed for user forge";
        assert_eq!(redact_dependency_error(raw), raw);
    }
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
