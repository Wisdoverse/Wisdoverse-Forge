//! Server-side record of upstream dependency failures (#1323).
//!
//! Scope, stated plainly. Client-visible error kinds carry fixed public text;
//! that is the guarantee, and it does not depend on this module. The
//! dependency's own error text (Docker, Stripe, git, an OIDC provider, a
//! credential store) goes only to an operator log line, after
//! [`redact_dependency_error`] has removed the secret shapes it knows. Logs are
//! operator-only. The redactor is best-effort defence in depth for a listed set
//! of shapes, tested by example: it is NOT a guarantee that no secret ever
//! reaches a log. See `docs/architecture/invariants.md` (Secrets).

use std::fmt::Display;
use std::sync::LazyLock;

use regex::Regex;

use crate::domain::project_clone::redact;

/// Log a dependency failure whose client-facing error uses fixed text.
pub(crate) fn log_dependency_failure(dependency: &'static str, operation: &str, err: impl Display) {
    let error = redact_dependency_error(&bounded_display(&err, REDACT_INPUT_MAX));
    tracing::warn!(dependency, operation, error = %error, "upstream dependency call failed");
}

/// Format `value` but stop copying after `max` characters, so an unbounded
/// error (a whole response body) is never copied in full before redaction.
pub(crate) fn bounded_display(value: &impl Display, max: usize) -> String {
    struct Capped {
        buf: String,
        left: usize,
    }
    impl std::fmt::Write for Capped {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            for c in s.chars() {
                if self.left == 0 {
                    // Stop formatting; the prefix collected so far is the result.
                    return Err(std::fmt::Error);
                }
                self.buf.push(c);
                self.left -= 1;
            }
            Ok(())
        }
    }
    let mut capped = Capped { buf: String::new(), left: max };
    let _ = std::fmt::Write::write_fmt(&mut capped, format_args!("{value}"));
    capped.buf
}

/// Input cap (characters) for one redaction: bounds the work on a huge
/// response body. Redaction runs on this prefix, so a value cut here can only
/// lose its tail, and quoted values left unterminated are still redacted.
pub(crate) const REDACT_INPUT_MAX: usize = 16 * 1024;
/// Output cap (characters) after digest restoration.
const REDACT_OUTPUT_MAX: usize = 1024;

/// Values that are plain words, not secrets: `token: expired`, `basic
/// connectivity failed`. A deliberately small stoplist.
const PROSE_WORDS: &[&str] = &[
    "authentication",
    "auth",
    "realm",
    "credentials",
    "access",
    "connectivity",
    "connection",
    "expired",
    "invalid",
    "missing",
    "required",
    "revoked",
    "denied",
    "rejected",
    "failed",
    "empty",
    "none",
    "null",
    "unset",
    "unknown",
];

/// True when `value` is a stoplisted word, optionally followed only by
/// punctuation (`realm=`, `expired.`).
fn is_prose_value(value: &str) -> bool {
    let alpha = value.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(value.len());
    let (head, rest) = value.split_at(alpha);
    PROSE_WORDS.contains(&head.to_ascii_lowercase().as_str()) && rest.chars().all(|c| matches!(c, '.' | '=' | '-'))
}

/// Remove known secret shapes from dependency error text before it is logged.
///
/// Best effort, one pass over at most [`REDACT_INPUT_MAX`] characters, output
/// capped at [`REDACT_OUTPUT_MAX`]. Shapes, in order: whole `Authorization` /
/// `Proxy-Authorization` values (any scheme); secret key-value pairs, i.e. any
/// key ending in `password`/`passwd`/`pwd`/`secret`/`token`/`_key` (so
/// `PGPASSWORD=`, `STRIPE_SECRET_KEY=`, `identitytoken`, `registrytoken`),
/// `api_key`, `aws_secret_access_key`, and a JSON `"auth"` key, with bare,
/// single- or double-quoted values (escaped quotes and unterminated quotes
/// included); bare `Bearer` tokens; bare `Basic` credentials; JWTs; AWS access
/// key ids; Stripe `sk_`/`rk_` test, live and org keys and `whsec_` secrets;
/// GitHub token prefixes. Then the clone redactor (URL userinfo, token query
/// values, long opaque runs) with `sha256:<64 hex>` image digests kept. A
/// stoplisted plain word as a value (`token: expired`) is kept.
///
/// Every pattern is a sequence of bounded character classes, and the `regex`
/// crate matches in linear time.
pub(crate) fn redact_dependency_error(raw: &str) -> String {
    const R: &str = "[REDACTED]";
    static AUTH_HEADER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)\b((?:proxy-)?authorization)("?\s*[:=]\s*)(?:"(?:[^"\\\r\n]|\\.)*(?:"|$)|[^"\r\n][^\r\n]*)"#)
            .expect("dependency-redaction authorization header regex must compile")
    });
    static SECRET_PAIR: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r#"(?i)(?:\b(aws_secret_access_key|api[_-]?key|[a-z0-9_]*(?:password|passwd|pwd|secret|token)|[a-z0-9_]*_key)|"(auth)")"#,
            r#"(["']?\s*[=:]\s*)"#,
            r#"(?:"(?:[^"\\]|\\.)*(?:"|$)|'(?:[^'\\]|\\.)*(?:'|$)|([^\s&"',;]+))"#,
        ))
        .expect("dependency-redaction key-value regex must compile")
    });
    static BEARER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(bearer)(\s+)([A-Za-z0-9._~+/=-]+)").expect("dependency-redaction bearer regex must compile")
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

    let input: String = raw.chars().take(REDACT_INPUT_MAX).collect();
    let s = AUTH_HEADER.replace_all(&input, format!("$1$2{R}").as_str());
    let s = SECRET_PAIR.replace_all(&s, |caps: &regex::Captures<'_>| {
        let key = caps.get(1).or_else(|| caps.get(2)).map_or("", |m| m.as_str());
        let quoted_key = caps.get(2).is_some();
        // Only the unquoted `token: <plain word>` form (`token: expired`) is prose;
        // every other assignment (`PGPASSWORD=access`, `"token": access`) is masked
        // whatever its value. A quoted key leaves its closing quote first in group 3.
        let bare_token_word = key.eq_ignore_ascii_case("token")
            && caps[3].trim_start().starts_with(':')
            && caps.get(4).is_some_and(|value| is_prose_value(value.as_str()));
        if bare_token_word {
            return caps[0].to_string();
        }
        if quoted_key { format!("\"{key}\"{}{R}", &caps[3]) } else { format!("{key}{}{R}", &caps[3]) }
    });
    let s = BEARER.replace_all(&s, format!("$1$2{R}").as_str());
    let s = BASIC.replace_all(&s, |caps: &regex::Captures<'_>| {
        if is_prose_value(&caps[3]) { caps[0].to_string() } else { format!("{}{}{R}", &caps[1], &caps[2]) }
    });
    let s = TOKEN_SHAPES.replace_all(&s, R);

    // Keep image digests out of the clone redactor's long-opaque-run fallback:
    // swap them for indexed placeholders, redact, then restore in one pass.
    let mut digests: Vec<String> = Vec::new();
    let s = DIGEST.replace_all(&s, |caps: &regex::Captures<'_>| {
        digests.push(caps[0].to_string());
        format!("\u{E000}{}\u{E001}", digests.len() - 1)
    });
    let redacted = redact(&s).into_string();
    let mut out = String::with_capacity(redacted.len());
    let mut parts = redacted.split('\u{E000}');
    out.push_str(parts.next().unwrap_or_default());
    for part in parts {
        match part.split_once('\u{E001}').and_then(|(idx, rest)| Some((digests.get(idx.parse::<usize>().ok()?)?, rest)))
        {
            Some((digest, rest)) => {
                out.push_str(digest);
                out.push_str(rest);
            }
            // A placeholder cut by the clone redactor's truncation: drop the fragment.
            None => out.push_str(part.split_once('\u{E001}').map_or("", |(_, rest)| rest)),
        }
    }
    out.chars().take(REDACT_OUTPUT_MAX).collect()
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
            &format!("host=db.example.com password='two {s}' dbname=forge"),
            &s,
            &["host=db.example.com", "dbname=forge"],
        );
        assert_shape(
            "postgres unquoted",
            &format!("host=db.example.com password={s} dbname=forge"),
            &s,
            &["host=db.example.com", "dbname=forge"],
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
            &format!("connect postgres://forge:{s}@db.example.com:5432/forge failed"),
            &s,
            &["db.example.com", "failed"],
        );
        assert_shape(
            "https userinfo",
            &format!("GET https://bot:{s}@registry.example.com/v2/ failed"),
            &s,
            &["registry.example.com", "failed"],
        );
    }

    #[test]
    fn redacts_env_assignments_and_docker_auth_config() {
        let s = letters();
        assert_shape(
            "pgpassword env",
            &format!("PGPASSWORD={s} psql -h db.example.com"),
            &s,
            &["psql -h db.example.com"],
        );
        assert_shape("secret env", &format!("export STRIPE_SECRET_KEY={s} && run"), &s, &["export", "&& run"]);
        assert_shape("token env", &format!("GH_TOKEN={s} gh api"), &s, &["gh api"]);
        assert_shape("lowercase key env", &format!("registry_key={s} rejected"), &s, &["rejected"]);
        assert_shape(
            "docker auth json",
            &format!(r#"{{"auths":{{"registry.example.com":{{"auth":"{s}=="}}}}}}"#),
            &s,
            &["registry.example.com"],
        );
        assert_shape("docker identitytoken", &format!(r#"{{"identitytoken": "{s}", "ok": true}}"#), &s, &["ok"]);
        assert_shape("docker registrytoken", &format!(r#"{{"registrytoken":"{s}"}} denied"#), &s, &["denied"]);
    }

    #[test]
    fn redacts_escaped_and_unterminated_quoted_values() {
        let s = letters();
        assert_shape("escaped quote", &format!(r#"{{"client_secret":"a\"b {s}","next":1}}"#), &s, &["next"]);
        assert_shape(
            "unterminated json value",
            &format!(r#"error body {{"client_secret":"demo {s}"#),
            &s,
            &["error body"],
        );
        assert_shape(
            "unterminated single quote",
            &format!("host=db.example.com password='cut {s}"),
            &s,
            &["host=db.example.com"],
        );
        assert_shape(
            "escaped authorization",
            &format!(r#"{{"Authorization": "Bearer a\"{s}", "host": "x"}}"#),
            &s,
            &["host"],
        );
    }

    #[test]
    fn keeps_plain_word_values() {
        for prose in ["token: expired", "basic connectivity failed", "auth: failed for user forge"] {
            assert_eq!(redact_dependency_error(prose), prose, "a stoplisted plain word is not a secret");
        }
    }

    #[test]
    fn explicit_assignments_are_masked_whatever_the_value() {
        for (label, raw, value) in [
            ("pgpassword plain word", "PGPASSWORD=access psql", "access"),
            ("password plain word", "password=basic dbname=forge", "basic"),
            ("password colon plain word", "password: required", "required"),
            ("token assignment plain word", "token=expired next", "expired"),
            ("secret env plain word", "CLIENT_SECRET=none ok", "none"),
        ] {
            let out = redact_dependency_error(raw);
            assert!(out.contains("[REDACTED]"), "{label}: the value is masked");
            assert!(
                !out.split_whitespace().any(|word| word.ends_with(&format!("={value}"))),
                "{label}: no plain value"
            );
        }
        assert_eq!(redact_dependency_error("password: required"), "password: [REDACTED]");
        // A quoted key is an explicit assignment, not prose.
        assert_eq!(redact_dependency_error(r#""token": access"#), r#""token": [REDACTED]"#);
        assert_eq!(redact_dependency_error("'token': access"), "'token': [REDACTED]");
    }

    #[test]
    fn bounded_display_stops_copying_at_the_cap() {
        let big = "x".repeat(100_000);
        assert_eq!(super::bounded_display(&big, 16).chars().count(), 16, "only the capped prefix is copied");
        assert_eq!(super::bounded_display(&"short", 16), "short");
    }

    #[test]
    fn output_is_bounded_with_many_digests() {
        let digest = format!("sha256:{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
        let raw = format!("image {digest} ").repeat(500);
        let out = redact_dependency_error(&raw);
        assert!(out.chars().count() <= 1024, "redacted output is capped");
        assert!(out.contains(&digest), "digests before the cap are restored");
        assert!(!out.contains('\u{E000}') && !out.contains('\u{E001}'), "no placeholder leaks into the output");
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
