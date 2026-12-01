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
/// Runs, in order: whole `Authorization` / `Proxy-Authorization` values; secret
/// key-value pairs (`=` or `:`, bare or single/double quoted, so
/// `password='two words'` and `"client_secret": "a b c"` lose the whole value);
/// bare `Bearer` tokens; bare `Basic` credentials unless the next word is prose
/// (`basic authentication`); JWTs; AWS access key ids; Stripe secret, restricted
/// and organization keys plus webhook secrets; GitHub tokens. Then the clone
/// redactor (URL userinfo, token query values, long opaque runs), with
/// `sha256:<64 hex>` image digests kept so Docker diagnostics stay useful.
///
/// Every pattern is a sequence of bounded character classes (no nested
/// unbounded quantifiers), and the `regex` crate matches in linear time.
pub(crate) fn redact_dependency_error(raw: &str) -> String {
    const R: &str = "[REDACTED]";
    static AUTH_HEADER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)\b((?:proxy-)?authorization)("?\s*[:=]\s*)(?:"[^"\r\n]*"|[^"\r\n][^\r\n]*)"#)
            .expect("dependency-redaction authorization header regex must compile")
    });
    static SECRET_PAIR: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?i)\b(aws_secret_access_key|(?:client_|access_|refresh_)?(?:password|passwd|pwd|secret|token|api[_-]?key))(["']?\s*[=:]\s*)(?:"[^"]*"|'[^']*'|[^\s&"',;]+)"#,
        )
        .expect("dependency-redaction key-value regex must compile")
    });
    static BEARER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(bearer)(\s+)[A-Za-z0-9._~+/=-]+").expect("dependency-redaction bearer regex must compile")
    });
    static BASIC: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(basic)(\s+)([A-Za-z0-9._~+/=-]+)").expect("dependency-redaction basic regex must compile")
    });
    static TOKEN_SHAPES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"\beyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+",
            r"|\b(?:AKIA|ASIA)[A-Z0-9]{16}\b",
            r"|\b(?:sk|rk)_(?:test|live|org)_[A-Za-z0-9_]+",
            r"|\bwhsec_[A-Za-z0-9]+",
            r"|\b(?:gh[pousr]_|github_pat_)[A-Za-z0-9_]+",
        ))
        .expect("dependency-redaction token-shape regex must compile")
    });
    static DIGEST: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"sha256:[0-9a-f]{64}").expect("dependency-redaction digest regex must compile"));

    let s = AUTH_HEADER.replace_all(raw, format!("$1$2{R}").as_str());
    let s = SECRET_PAIR.replace_all(&s, format!("$1$2{R}").as_str());
    let s = BEARER.replace_all(&s, format!("$1$2{R}").as_str());
    let s = BASIC.replace_all(&s, |caps: &regex::Captures<'_>| {
        // Prose: a known word, optionally followed only by punctuation (`realm=`, `authentication.`).
        let word = &caps[3];
        let prose_len = word.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(word.len());
        let (head, rest) = word.split_at(prose_len);
        let is_prose = matches!(
            head.to_ascii_lowercase().as_str(),
            "authentication" | "auth" | "realm" | "credentials" | "access"
        ) && rest.chars().all(|c| matches!(c, '.' | '=' | '-'));
        if is_prose { caps[0].to_string() } else { format!("{}{}{R}", &caps[1], &caps[2]) }
    });
    let s = TOKEN_SHAPES.replace_all(&s, R);

    // Keep image digests out of the clone redactor's long-opaque-run fallback.
    let digests: Vec<String> = DIGEST.find_iter(&s).map(|m| m.as_str().to_string()).collect();
    let mut index = 0;
    let s = DIGEST.replace_all(&s, |_: &regex::Captures<'_>| {
        index += 1;
        format!("\u{E000}{}\u{E001}", index - 1)
    });
    let mut out = redact(&s).into_string();
    for (i, digest) in digests.iter().enumerate() {
        out = out.replace(&format!("\u{E000}{i}\u{E001}"), digest);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::redact_dependency_error;

    /// Random hex secret body so no literal secret lives in the source.
    fn secret() -> String {
        uuid::Uuid::new_v4().simple().to_string()[..20].to_string()
    }

    /// Random letters-only secret (the shape a digit-based rule would miss).
    fn letters() -> String {
        uuid::Uuid::new_v4().simple().to_string()[..12].bytes().map(|b| char::from(b'a' + (b % 26))).collect()
    }

    /// One shape per case: the secret marker must be gone and the named
    /// surrounding words must remain.
    fn assert_shape(label: &str, raw: &str, secret: &str, keep: &[&str]) {
        let out = redact_dependency_error(raw);
        assert!(!out.contains(secret), "{label}: secret marker must be redacted");
        for word in keep {
            assert!(out.contains(word), "{label}: surrounding text must remain");
        }
    }

    #[test]
    fn redacts_authorization_headers_whatever_the_scheme() {
        let s = letters();
        assert_shape(
            "authorization bearer",
            &format!("GET /v1 Authorization: Bearer {s}\nupstream refused"),
            &s,
            &["GET /v1", "upstream refused"],
        );
        assert_shape(
            "authorization digest",
            &format!("sent Authorization: Digest username=\"bot\", response=\"{s}\"\nthen failed"),
            &s,
            &["sent", "then failed"],
        );
        assert_shape(
            "proxy-authorization",
            &format!("proxy said no; Proxy-Authorization: Negotiate {s}\nretrying"),
            &s,
            &["proxy said no", "retrying"],
        );
        assert_shape(
            "json authorization",
            &format!(r#"{{"Authorization": "token {s}", "host": "api.example.com"}}"#),
            &s,
            &["host", "api.example.com"],
        );
    }

    #[test]
    fn redacts_bare_bearer_and_basic_tokens() {
        let s = letters();
        assert_shape(
            "bare bearer letters-only",
            &format!("using bearer {s} for request"),
            &s,
            &["using", "for request"],
        );
        assert_shape("bare basic letters-only", &format!("sent Basic {s} to proxy"), &s, &["sent", "to proxy"]);
        let h = secret();
        assert_shape("bare basic base64", &format!("sent Basic {h}== to proxy"), &h, &["sent", "to proxy"]);
    }

    #[test]
    fn keeps_basic_prose() {
        for prose in [
            "server requires basic authentication.",
            "falling back to basic auth for the registry",
            "WWW-Authenticate: Basic realm=\"registry\"",
            "invalid basic credentials supplied",
            "basic access denied",
        ] {
            assert_eq!(redact_dependency_error(prose), prose, "basic prose must survive unchanged");
        }
    }

    #[test]
    fn redacts_quoted_and_unquoted_secret_pairs() {
        let s = letters();
        assert_shape(
            "postgres single-quoted",
            &format!("host=db.internal password='two {s}' dbname=forge"),
            &s,
            &["host=db.internal", "dbname=forge"],
        );
        assert_shape(
            "postgres unquoted",
            &format!("host=db.internal password={s} dbname=forge"),
            &s,
            &["host=db.internal", "dbname=forge"],
        );
        assert_shape(
            "json secret with spaces",
            &format!(r#"{{"client_secret": "a b {s}", "client_id": "forge"}}"#),
            &s,
            &["client_id", "forge"],
        );
        assert_shape("pwd pair", &format!("Server=db;Pwd={s};Database=forge"), &s, &["Server=db", "Database=forge"]);
        assert_shape("api_key pair", &format!("api_key={s} rejected"), &s, &["rejected"]);
        assert_shape("token json pair", &format!(r#"{{"token":"{s}","ok":false}}"#), &s, &["ok"]);
        assert_shape(
            "aws secret pair",
            &format!("aws_secret_access_key = {s} region=eu-west-1"),
            &s,
            &["region=eu-west-1"],
        );
    }

    #[test]
    fn redacts_token_shapes() {
        let s = secret();
        assert_shape(
            "jwt",
            &format!("token eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIx{s}.sig{s} expired at noon"),
            &s,
            &["expired at noon"],
        );
        let aws = format!("AKIA{}", s[..16].to_ascii_uppercase());
        assert_shape("aws access key id", &format!("key {aws} is not authorized"), &aws, &["is not authorized"]);
        let asia = format!("ASIA{}", s[..16].to_ascii_uppercase());
        assert_shape("aws session key id", &format!("key {asia} expired"), &asia, &["expired"]);
        assert_shape(
            "stripe secret key",
            &format!("Invalid API Key provided: sk_test_{s} please check"),
            &s,
            &["Invalid API Key provided", "please check"],
        );
        assert_shape("stripe live key", &format!("key sk_live_{s} expired"), &s, &["expired"]);
        assert_shape("stripe org key", &format!("key sk_org_{s} lacks scope"), &s, &["lacks scope"]);
        assert_shape("stripe restricted key", &format!("rk_live_{s} lacks permission"), &s, &["lacks permission"]);
        assert_shape(
            "stripe webhook secret",
            &format!("signing with whsec_{s} failed"),
            &s,
            &["signing with", "failed"],
        );
        for prefix in ["ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_"] {
            assert_shape("github token", &format!("push with {prefix}{s} denied"), &s, &["push with", "denied"]);
        }
        assert_shape(
            "postgres userinfo",
            &format!("connect postgres://forge:{s}@db.internal:5432/forge failed"),
            &s,
            &["db.internal", "failed"],
        );
        assert_shape(
            "https userinfo",
            &format!("GET https://bot:{s}@registry.example.com/v2/ failed"),
            &s,
            &["registry.example.com", "failed"],
        );
    }

    #[test]
    fn keeps_ordinary_text_and_image_digests() {
        let raw = "Docker daemon at /var/run/docker.sock refused basic authentication: connection refused (os error 111); password authentication failed for user forge";
        assert_eq!(redact_dependency_error(raw), raw);
        let digest = format!("sha256:{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
        let raw = format!("image {digest} not found in registry.example.com");
        assert_eq!(redact_dependency_error(&raw), raw, "an image digest is a diagnostic, not a secret");
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    // Log assertions live in tests/dependency_error_logging.rs: one test per
    // binary, so no other test can cache the shared callsite as disabled.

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
