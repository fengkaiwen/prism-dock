//! Best-effort secret masking applied to every tool result before it is sent to the model.

use regex::{Captures, Regex};
use std::sync::LazyLock;

const MASK: &str = "***";

static PEM_BLOCK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?(-----END [A-Z0-9 ]*PRIVATE KEY-----|\z)")
        .unwrap()
});

/// `KEY=value` / `KEY: value` / `"key": "value"` where the key name looks secret.
static KEY_VALUE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)(?P<key>["']?[A-Za-z0-9_.\-]*(?:password|passwd|pwd|secret|token|api[_-]?key|apikey|access[_-]?key|private[_-]?key|credential)[A-Za-z0-9_.\-]*["']?)(?P<sep>\s*[:=]\s*)(?P<val>"[^"\r\n]*"|'[^'\r\n]*'|[^\s,;}\]]+)"#,
    )
    .unwrap()
});

static BEARER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(bearer)\s+[A-Za-z0-9._~+/=\-]+").unwrap());
static URL_CREDS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?P<pre>[a-zA-Z][a-zA-Z0-9+.\-]*://[^/\s:@]+:)[^@\s/]+@").unwrap());
static AWS_AK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bAKIA[0-9A-Z]{16}\b").unwrap());
static ALIYUN_AK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bLTAI[0-9A-Za-z]{12,20}\b").unwrap());
static SK_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bsk-[A-Za-z0-9_\-]{20,}\b").unwrap());

pub fn redact_secrets(input: &str) -> String {
    let s = PEM_BLOCK.replace_all(input, "-----PRIVATE KEY *** (已隐藏)-----");
    let s = URL_CREDS.replace_all(&s, "${pre}***@");
    let s = BEARER.replace_all(&s, "$1 ***");
    let s = KEY_VALUE.replace_all(&s, |c: &Captures| {
        let val = &c["val"];
        let masked = if val.starts_with('"') {
            format!("\"{MASK}\"")
        } else if val.starts_with('\'') {
            format!("'{MASK}'")
        } else {
            MASK.to_string()
        };
        format!("{}{}{}", &c["key"], &c["sep"], masked)
    });
    let s = AWS_AK.replace_all(&s, MASK);
    let s = ALIYUN_AK.replace_all(&s, MASK);
    let s = SK_KEY.replace_all(&s, MASK);
    s.into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_pem_and_env() {
        let pem = "before\n-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAA\nAAAA\n-----END OPENSSH PRIVATE KEY-----\nafter";
        let out = redact_secrets(pem);
        assert!(!out.contains("b3BlbnNzaC1rZXktdjEAAAAA"));
        assert!(out.contains("before") && out.contains("after"));
        assert!(out.contains("***"));

        assert_eq!(redact_secrets("DB_PASSWORD=abc123"), "DB_PASSWORD=***");
        assert_eq!(redact_secrets("export GITHUB_TOKEN=ghp_xxx"), "export GITHUB_TOKEN=***");
        assert_eq!(
            redact_secrets(r#"{"api_key": "x-1", "name": "web"}"#),
            r#"{"api_key": "***", "name": "web"}"#
        );
        assert_eq!(redact_secrets("secret: hunter2"), "secret: ***");
        assert_eq!(redact_secrets("key AKIAABCDEFGHIJKLMNOP end"), "key *** end");
        assert_eq!(redact_secrets("id LTAI5tAbCdEfGhIjKlMn end"), "id *** end");
        assert_eq!(
            redact_secrets("postgres://u:pw@db:5432/app"),
            "postgres://u:***@db:5432/app"
        );
        assert_eq!(
            redact_secrets("Authorization: Bearer abc.def-ghi"),
            "Authorization: Bearer ***"
        );
        assert_eq!(
            redact_secrets("using sk-abcdefghijklmnopqrstuvwx now"),
            "using *** now"
        );
        let plain = "CPU 12% load 0.3\nnginx running on :80";
        assert_eq!(redact_secrets(plain), plain);
    }
}
