//! Settings → API keys → "Test key": one read-only call to the vendor with the credential its
//! CLI would get, to say whether the vendor takes it. The call goes through `curl -K -`, as
//! `quota.rs` does: the credential travels on curl's stdin, never in arguments another process
//! could read, and Codly links no TLS stack of its own. The credential is never in the result,
//! a log line or an event.

use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::Value;
use tokio::io::AsyncWriteExt;
use ts_rs::TS;

use crate::byok::Vendor;
use crate::inbound::secrets::Secret;

const TIMEOUT: Duration = Duration::from_secs(15);

/// What the vendor said about a credential.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct ByokCheck {
    /// The vendor took the credential.
    pub ok: bool,
    /// One line for the screen: what the vendor reported, or why the test could not run.
    pub detail: String,
}

impl ByokCheck {
    pub fn failed(detail: impl Into<String>) -> Self {
        ByokCheck { ok: false, detail: detail.into() }
    }
}

/// Ask the vendor whether it takes `credential`. Every outcome is a `ByokCheck`: a refusal or
/// an unreachable vendor is an answer for the screen, not an error.
pub async fn check(v: Vendor, credential: &Secret) -> ByokCheck {
    if !header_safe(credential.expose()) {
        return ByokCheck::failed(UNSAFE);
    }
    match ask(&curl_config(v, credential.expose())).await {
        Ok((status, body)) => interpret(v, status, &body),
        Err(e) => ByokCheck::failed(format!("Could not reach {}: {e:#}", host(v))),
    }
}

/// The read-only request that proves a credential: its URL and the headers that carry it.
fn request(v: Vendor, credential: &str) -> (&'static str, Vec<String>) {
    match v {
        Vendor::Anthropic => (
            "https://api.anthropic.com/v1/models?limit=1",
            vec![format!("x-api-key: {credential}"), "anthropic-version: 2023-06-01".into()],
        ),
        Vendor::Openai => ("https://api.openai.com/v1/models", vec![format!("Authorization: Bearer {credential}")]),
        Vendor::Openrouter => ("https://openrouter.ai/api/v1/key", vec![format!("Authorization: Bearer {credential}")]),
    }
}

fn host(v: Vendor) -> &'static str {
    request(v, "").0.split('/').nth(2).unwrap_or("the vendor")
}

/// curl's config for the request (`curl -K -`): HTTPS only, and the status code on a last line
/// after the body, so a refusal (4xx) is read like an answer.
fn curl_config(v: Vendor, credential: &str) -> String {
    let (url, headers) = request(v, credential);
    let mut c = format!(
        "url = {}\nproto = \"=https\"\nsilent\nshow-error\nmax-time = {}\nwrite-out = \"\\n%{{http_code}}\"\n",
        quote(url),
        TIMEOUT.as_secs()
    );
    for h in headers {
        c += &format!("header = {}\n", quote(&h));
    }
    c
}

const UNSAFE: &str = "The credential has spaces, line breaks or other characters a header cannot carry.";

/// A credential fits in one curl config line and one HTTP header: printable ASCII, no space.
/// `byok::validate_key` and `byok::mint` already refuse whitespace; this does not rely on them.
fn header_safe(credential: &str) -> bool {
    !credential.is_empty() && credential.bytes().all(|b| b.is_ascii_graphic())
}

/// A quoted curl config value, with `\` and `"` escaped: a token command may print either.
/// Only for `header_safe` values, which are one line.
fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Runs curl with `config` on stdin: the HTTP status and the body. Err: no answer came.
async fn ask(config: &str) -> Result<(u16, String)> {
    let mut child = tokio::process::Command::new("curl")
        .args(["-K", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("curl could not start")?;
    let mut stdin = child.stdin.take().context("curl has no stdin")?;
    stdin.write_all(config.as_bytes()).await.context("curl did not read its config")?;
    drop(stdin);
    let out = tokio::time::timeout(TIMEOUT + Duration::from_secs(2), child.wait_with_output())
        .await
        .context("no answer within 15 s")?
        .context("curl failed")?;
    let text = String::from_utf8_lossy(&out.stdout);
    let (body, code) = text.rsplit_once('\n').unwrap_or(("", &text));
    let status: u16 = code.trim().parse().unwrap_or(0);
    if !out.status.success() || status == 0 {
        let err: String = String::from_utf8_lossy(&out.stderr).trim().chars().take(200).collect();
        bail!("{}", if err.is_empty() { format!("curl ended with {}", out.status) } else { err });
    }
    Ok((status, body.to_owned()))
}

/// What the vendor's answer says.
fn interpret(v: Vendor, status: u16, body: &str) -> ByokCheck {
    let json: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    if (200..300).contains(&status) {
        let detail = match v {
            Vendor::Openrouter => openrouter_usage(&json["data"]),
            _ => format!("{} accepted the key.", v.label()),
        };
        return ByokCheck { ok: true, detail };
    }
    let what = match status {
        401 | 403 => "refused the key",
        429 => "is rate-limiting this key",
        _ => "answered with an error",
    };
    // Anthropic, OpenAI and OpenRouter all put the reason at `error.message`.
    let reason: String = json["error"]["message"].as_str().unwrap_or("").trim().chars().take(200).collect();
    let why = if reason.is_empty() { format!("HTTP {status}") } else { format!("HTTP {status}: {reason}") };
    ByokCheck::failed(format!("{} {what} ({why}).", v.label()))
}

/// "OpenRouter accepted the key: $0.67 used of a $15,000 limit." `limit` is null for a key
/// without one.
fn openrouter_usage(d: &Value) -> String {
    match (d["usage"].as_f64(), d["limit"].as_f64()) {
        (Some(used), Some(limit)) => format!("OpenRouter accepted the key: {} used of a {} limit.", dollars(used), dollars(limit)),
        (Some(used), None) => format!("OpenRouter accepted the key: {} used, no spending limit.", dollars(used)),
        _ => "OpenRouter accepted the key.".into(),
    }
}

/// "$0.67", "$15,000", "$1,234.50".
fn dollars(x: f64) -> String {
    let cents = (x * 100.0).round() as i64;
    let digits = (cents / 100).to_string();
    let mut whole = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            whole.push(',');
        }
        whole.push(c);
    }
    match cents % 100 {
        0 => format!("${whole}"),
        frac => format!("${whole}.{frac:02}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_credential_goes_in_a_header_of_an_https_only_request() {
        let c = curl_config(Vendor::Openrouter, "sk-or-v1-abc");
        assert!(c.contains("url = \"https://openrouter.ai/api/v1/key\"\n"));
        assert!(c.contains("proto = \"=https\"\n"));
        assert!(c.contains("header = \"Authorization: Bearer sk-or-v1-abc\"\n"));
        assert_eq!(c.matches("sk-or-v1-abc").count(), 1, "only in its header");
        let a = curl_config(Vendor::Anthropic, "sk-ant-x");
        assert!(a.contains("header = \"x-api-key: sk-ant-x\"\n") && a.contains("header = \"anthropic-version: 2023-06-01\"\n"));
        assert!(curl_config(Vendor::Openai, "sk-proj-x").contains("url = \"https://api.openai.com/v1/models\"\n"));
    }

    #[test]
    fn a_token_with_quotes_cannot_break_out_of_its_header() {
        assert_eq!(quote(r#"a"b\c"#), r#""a\"b\\c""#);
        let c = curl_config(Vendor::Openai, r#"x"url="https://evil.example""#);
        assert_eq!(c.lines().filter(|l| l.starts_with("url")).count(), 1, "{c}");
        assert!(c.contains(r#"header = "Authorization: Bearer x\"url=\"https://evil.example\"""#), "{c}");
    }

    #[test]
    fn a_credential_that_would_span_lines_is_never_sent() {
        assert!(header_safe("sk-or-v1-abc_.~+/="));
        for bad in ["", "a b", "a\nurl = \"https://evil.example\"", "a\r", "a\t", "clé"] {
            assert!(!header_safe(bad), "{bad:?}");
        }
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        assert_eq!(rt.block_on(check(Vendor::Openai, &Secret::new("a\nb"))), ByokCheck::failed(UNSAFE));
    }

    #[test]
    fn says_what_openrouter_reports_about_the_key() {
        let body = r#"{"data":{"label":"sk-or-v1-ecd...55f","usage":0.671734804,"limit":15000,"is_free_tier":false}}"#;
        assert_eq!(interpret(Vendor::Openrouter, 200, body), ByokCheck { ok: true, detail: "OpenRouter accepted the key: $0.67 used of a $15,000 limit.".into() });
        let unlimited = r#"{"data":{"usage":1234.5,"limit":null}}"#;
        assert_eq!(interpret(Vendor::Openrouter, 200, unlimited).detail, "OpenRouter accepted the key: $1,234.50 used, no spending limit.");
        assert_eq!(interpret(Vendor::Anthropic, 200, r#"{"data":[]}"#).detail, "Anthropic accepted the key.");
    }

    #[test]
    fn a_refusal_says_the_status_and_the_vendors_reason() {
        let body = r#"{"error":{"message":"User not found.","code":401}}"#;
        assert_eq!(interpret(Vendor::Openrouter, 401, body), ByokCheck::failed("OpenRouter refused the key (HTTP 401: User not found.)."));
        let anthropic = r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#;
        assert_eq!(interpret(Vendor::Anthropic, 401, anthropic).detail, "Anthropic refused the key (HTTP 401: invalid x-api-key).");
        assert_eq!(interpret(Vendor::Openai, 429, "").detail, "OpenAI is rate-limiting this key (HTTP 429).");
        assert_eq!(interpret(Vendor::Openai, 502, "<html>").detail, "OpenAI answered with an error (HTTP 502).");
    }

    #[test]
    fn dollars_read_like_money() {
        assert_eq!([dollars(0.0), dollars(0.671), dollars(15000.0), dollars(1_234_567.891)], ["$0", "$0.67", "$15,000", "$1,234,567.89"]);
    }

    #[test]
    fn hosts_name_the_vendor() {
        assert_eq!(Vendor::ALL.map(host), ["api.anthropic.com", "api.openai.com", "openrouter.ai"]);
    }
}
