use super::*;
#[cfg(target_os = "macos")]
use tokio::process::Command;

struct ClaudeOAuth {
    token: String,
    plan: Option<String>,
    access_expires_at: Option<i64>,
    refresh_expires_at: Option<i64>,
}

impl ClaudeOAuth {
    fn unavailable(&self, now: i64) -> (LiveProbeOutcome, i64) {
        let sign_in_required = self.refresh_expires_at.is_some_and(|expiry| expiry <= now);
        (
            LiveProbeOutcome {
                plan_label: self.plan.as_deref().map(format_plan_label),
                waiting_for_cli_refresh: !sign_in_required,
                status_note: Some(if sign_in_required {
                    "Sign-in required — run `claude auth login`".into()
                } else {
                    "Usage unavailable until Claude Code refreshes this profile on a turn.".into()
                }),
                source: Some(QuotaSource::Unavailable),
                ..Default::default()
            },
            LIVE_QUOTA_CACHE_TTL_MS,
        )
    }
}

pub(super) async fn probe_claude_live(
    http: &reqwest::Client,
    endpoint: &str,
    now: i64,
    profile: Option<&Path>,
) -> (LiveProbeOutcome, i64) {
    let credentials = read_claude_oauth_credentials(profile).await;
    let has_subscription_credentials = credentials.is_some();
    if let Some(mut credentials) = credentials {
        for attempt in 0..2 {
            let rejected = if credentials
                .access_expires_at
                .is_some_and(|expiry| expiry <= now)
            {
                true
            } else if let Ok(response) = http
                .get(endpoint)
                .bearer_auth(&credentials.token)
                .header("anthropic-beta", "oauth-2025-04-20")
                .header(reqwest::header::ACCEPT, "application/json")
                .send()
                .await
            {
                match response.status() {
                    reqwest::StatusCode::TOO_MANY_REQUESTS => {
                        return (
                            LiveProbeOutcome {
                                plan_label: credentials.plan.as_deref().map(format_plan_label),
                                status_note: Some(
                                    "Anthropic usage API rate-limited (cached 10m)".into(),
                                ),
                                source: Some(QuotaSource::Unavailable),
                                ..Default::default()
                            },
                            RATE_LIMIT_CACHE_TTL_MS,
                        );
                    }
                    reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN => true,
                    status if status.is_success() => {
                        if let Ok(json) = response.json::<Value>().await {
                            return (
                                parse_claude_usage_json(&json, credentials.plan.as_deref()),
                                LIVE_QUOTA_CACHE_TTL_MS,
                            );
                        }
                        false
                    }
                    _ => false,
                }
            } else {
                false
            };
            if !rejected {
                break;
            }
            // The native CLI owns credential refresh. Its next turn can rotate the
            // token while this probe runs, so reread the profile before retrying.
            if attempt == 0
                && let Some(updated) = read_claude_oauth_credentials(profile).await
                && updated.token != credentials.token
            {
                credentials = updated;
            } else {
                return credentials.unavailable(now);
            }
        }
    }

    if std::env::var_os("ANTHROPIC_API_KEY").is_some_and(|v| !v.is_empty()) {
        return (
            LiveProbeOutcome {
                plan_label: Some("Anthropic API Key".into()),
                status_note: Some("Pay-per-token API key (no 5h/7d cap)".into()),
                source: Some(QuotaSource::Unavailable),
                ..Default::default()
            },
            LIVE_QUOTA_CACHE_TTL_MS,
        );
    }

    let note = if has_subscription_credentials
        || std::env::var_os("CLAUDE_CODE_OAUTH_TOKEN").is_some_and(|value| !value.is_empty())
    {
        "Could not load Claude Code subscription usage for this profile"
    } else if find_cli_binary("claude").is_some() {
        "Run `claude auth login` to load subscription quota"
    } else {
        "Claude Code CLI not installed"
    };
    (
        LiveProbeOutcome {
            status_note: Some(note.into()),
            source: Some(QuotaSource::Unavailable),
            ..Default::default()
        },
        LIVE_QUOTA_CACHE_TTL_MS,
    )
}

fn parse_claude_usage_json(json: &Value, sub_type: Option<&str>) -> LiveProbeOutcome {
    let mut out = LiveProbeOutcome {
        plan_label: sub_type.map(format_plan_label),
        source: Some(QuotaSource::LiveProbe),
        status_note: Some("Live · Anthropic Usage API".into()),
        ..Default::default()
    };

    let defs = [
        ("five_hour", "5h", "5-hour", Some(300i64)),
        ("seven_day", "7d", "Weekly · All models", Some(10080)),
        (
            "seven_day_sonnet",
            "7d_sonnet",
            "Weekly · Sonnet",
            Some(10080),
        ),
        ("seven_day_opus", "7d_opus", "Weekly · Opus", Some(10080)),
    ];

    for (key, id, label, mins) in defs {
        let Some(w) = json.get(key).filter(|v| v.is_object()) else {
            continue;
        };
        let Some(util) = w.get("utilization").and_then(Value::as_f64) else {
            continue;
        };
        let rem = (100.0 - util as f32).clamp(0.0, 100.0);
        let resets_at = w
            .get("resets_at")
            .and_then(Value::as_str)
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.timestamp_millis());

        if id == "5h" {
            out.window_5h_remaining_pct = Some(rem);
            out.window_5h_resets_at = resets_at;
        } else if id == "7d" {
            out.weekly_remaining_pct = Some(rem);
            out.weekly_resets_at = resets_at;
        }

        out.windows.push(QuotaWindow {
            id: id.into(),
            label: label.into(),
            remaining_pct: rem,
            resets_at,
            window_mins: mins,
        });
    }

    if let Some(extra) = json.get("extra_usage").filter(|v| v.is_object())
        && extra.get("is_enabled").and_then(Value::as_bool) == Some(true)
    {
        let used = extra.get("used_credits").and_then(Value::as_f64);
        let limit = extra.get("monthly_limit").and_then(Value::as_f64);
        if let (Some(u), Some(l)) = (used, limit) {
            out.credits_label = Some(format!("Extra usage: {u:.0}/{l:.0}"));
        } else {
            out.credits_label = Some("Extra usage enabled".into());
        }
    }

    out
}

async fn read_claude_oauth_credentials(profile: Option<&Path>) -> Option<ClaudeOAuth> {
    let claude_dir = profile_home(profile, "CLAUDE_CONFIG_DIR", ".claude");

    if let Some(dir) = claude_dir {
        let cred_path = dir.join(".credentials.json");
        if let Ok(raw) = std::fs::read_to_string(&cred_path)
            && let Some(parsed) = extract_claude_oauth_from_json(&raw)
        {
            return Some(parsed);
        }
    }

    #[cfg(target_os = "macos")]
    if profile.is_none()
        && let Ok(Ok(out)) = tokio::time::timeout(
            Duration::from_secs(2),
            Command::new("security")
                .args([
                    "find-generic-password",
                    "-s",
                    "Claude Code-credentials",
                    "-w",
                ])
                .output(),
        )
        .await
        && out.status.success()
    {
        let raw = String::from_utf8_lossy(&out.stdout);
        if let Some(parsed) = extract_claude_oauth_from_json(&raw) {
            return Some(parsed);
        }
    }

    None
}

fn extract_claude_oauth_from_json(raw: &str) -> Option<ClaudeOAuth> {
    let json: Value = serde_json::from_str(raw.trim()).ok()?;
    let oauth = json.get("claudeAiOauth").unwrap_or(&json);
    let token = oauth
        .get("accessToken")
        .and_then(Value::as_str)?
        .trim()
        .to_string();
    if token.is_empty() {
        return None;
    }
    let sub = oauth
        .get("subscriptionType")
        .or_else(|| oauth.get("rateLimitTier"))
        .and_then(Value::as_str)
        .map(str::to_string);
    Some(ClaudeOAuth {
        token,
        plan: sub,
        access_expires_at: oauth.get("expiresAt").and_then(Value::as_i64),
        refresh_expires_at: oauth.get("refreshTokenExpiresAt").and_then(Value::as_i64),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn expired_claude_access_token_uses_the_refresh_expiry_for_sign_in_status() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(".credentials.json");
        let http = reqwest::Client::new();
        for (refresh, expected) in [
            (
                Some(30_000),
                "Usage unavailable until Claude Code refreshes this profile on a turn.",
            ),
            (
                None,
                "Usage unavailable until Claude Code refreshes this profile on a turn.",
            ),
            (Some(10_000), "Sign-in required — run `claude auth login`"),
        ] {
            std::fs::write(
                &file,
                serde_json::json!({
                    "claudeAiOauth": {
                        "accessToken": "fixture-only",
                        "expiresAt": 10_000,
                        "refreshTokenExpiresAt": refresh,
                    },
                })
                .to_string(),
            )
            .unwrap();
            let (outcome, _) =
                probe_claude_live(&http, "http://127.0.0.1:1", 20_000, Some(dir.path())).await;
            assert_eq!(outcome.status_note.as_deref(), Some(expected));
        }
    }

    #[tokio::test]
    async fn retried_claude_usage_reads_the_token_rotated_by_the_cli() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(".credentials.json");
        std::fs::write(&file, r#"{"accessToken":"old-fixture"}"#).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let fixture = tokio::spawn(async move {
            for (token, response) in [
                (
                    "old-fixture",
                    "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                ),
                (
                    "new-fixture",
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                ),
            ] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    request.push(stream.read_u8().await.unwrap());
                }
                assert!(
                    String::from_utf8(request)
                        .unwrap()
                        .contains(&format!("authorization: Bearer {token}"))
                );
                if token == "old-fixture" {
                    std::fs::write(&file, r#"{"accessToken":"new-fixture"}"#).unwrap();
                }
                stream.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        let (outcome, _) = probe_claude_live(&http, &endpoint, 20_000, Some(dir.path())).await;
        assert!(matches!(outcome.source, Some(QuotaSource::LiveProbe)));
        fixture.await.unwrap();
    }

    #[test]
    fn parses_claude_oauth_usage_windows() {
        let payload = json!({
            "five_hour": { "utilization": 22.0, "resets_at": "2026-11-26T04:00:00Z" },
            "seven_day": { "utilization": 65.5, "resets_at": "2026-11-30T00:00:00Z" },
            "seven_day_sonnet": { "utilization": 10.0, "resets_at": "2026-11-30T00:00:00Z" }
        });
        let parsed = parse_claude_usage_json(&payload, Some("max_5x"));
        assert_eq!(parsed.plan_label.as_deref(), Some("Max 5x"));
        assert_eq!(parsed.window_5h_remaining_pct, Some(78.0));
        assert_eq!(parsed.weekly_remaining_pct, Some(34.5));
        assert_eq!(parsed.windows.len(), 3);
        assert!(parsed.window_5h_resets_at.is_some());
    }
}
