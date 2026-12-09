use std::collections::HashSet;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use mh_core::{AdapterModelCatalog, ConfigOptionChoice, ModelChoiceDetail, QuotaWindow};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;

use crate::AcpError;
use crate::platform::{ProcessTreeGuard, prepare_isolated_command, resolve_command};

pub fn is_antigravity_model_error(text: &str) -> bool {
    let text = text
        .trim()
        .trim_start_matches(['⚠', '\u{fe0f}'])
        .trim_start();
    let Some(key) = text
        .strip_prefix("failed to construct executor: unknown model key ")
        .and_then(|text| text.strip_suffix(": model not found"))
    else {
        return false;
    };
    !key.is_empty()
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
}

pub(crate) async fn run_agy(
    command: &str,
    profile: Option<&Path>,
    extra_env: &[(String, String)],
    args: &[&str],
) -> Option<String> {
    run_agy_checked(command, profile, extra_env, args)
        .await
        .ok()
}

/// Standalone agy commands resolve data under the OS home directory even when
/// GEMINI_HOME is set. ACP has explicit directory flags, which the CLI rejects.
fn cli_home(profile: &Path) -> Result<tempfile::TempDir, AcpError> {
    let profile = dunce::canonicalize(profile)?;
    let home = tempfile::tempdir()?;
    let gemini = home.path().join(".gemini");
    #[cfg(windows)]
    junction::create(&profile, &gemini)?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(&profile, &gemini)?;
    Ok(home)
}

pub(crate) async fn run_agy_checked(
    command: &str,
    profile: Option<&Path>,
    extra_env: &[(String, String)],
    args: &[&str],
) -> Result<String, AcpError> {
    let args: Vec<_> = args.iter().map(|arg| (*arg).to_string()).collect();
    let (program, args) = resolve_command(command, &args)?;
    let mut process = Command::new(program);
    crate::worker_process::strip_ambient_credentials(process.as_std_mut());
    process
        .args(args)
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .env("AGY_CLI_NONINTERACTIVE_HEADLESS", "true")
        // agy's print-mode OAuth fallback can open the local browser even with
        // stdin closed. Its remote flow prints a URL and waits for input.
        .env("SSH_CONNECTION", "127.0.0.1 1 127.0.0.1 1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let home = profile.map(cli_home).transpose()?;
    if let (Some(path), Some(home)) = (profile, &home) {
        process
            .env("GEMINI_HOME", dunce::simplified(path))
            .env("HOME", home.path())
            .env("USERPROFILE", home.path());
    }
    prepare_isolated_command(&mut process);
    process.envs(extra_env.iter().cloned());
    let mut child = process.spawn()?;
    let mut guard = ProcessTreeGuard::attach(&child);
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| AcpError::ProcessExited("Missing Antigravity stdout".into()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| AcpError::ProcessExited("Missing Antigravity stderr".into()))?;
    let result = tokio::time::timeout(Duration::from_secs(15), async {
        let mut output = Vec::new();
        let diagnostic = async {
            let mut lines = BufReader::new(stderr).lines();
            while let Some(line) = lines.next_line().await? {
                if line.contains("Authentication required")
                    || line.contains("Waiting for authentication")
                {
                    return Err(AcpError::AuthenticationRequired);
                }
            }
            Ok(())
        };
        let (status, _, _) = tokio::try_join!(
            async { child.wait().await.map_err(AcpError::from) },
            async {
                stdout
                    .read_to_end(&mut output)
                    .await
                    .map_err(AcpError::from)
            },
            diagnostic,
        )?;
        if !status.success() {
            return Err(AcpError::ProcessExited(format!(
                "Antigravity CLI exited with {status}"
            )));
        }
        Ok(String::from_utf8_lossy(&output).into_owned())
    })
    .await;
    guard.kill_tree();
    let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
    result.map_err(|_| AcpError::Timeout("Antigravity CLI".into()))?
}

pub(crate) fn model_catalog(text: &str, adapter_id: &str) -> Option<AdapterModelCatalog> {
    let mut details: Vec<ModelChoiceDetail> = Vec::new();
    let mut efforts: Vec<ConfigOptionChoice> = Vec::new();
    for row in text.lines() {
        let Some((id, label)) = row.trim().split_once('\t') else {
            continue;
        };
        if id.is_empty()
            || label.is_empty()
            || !id
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || b"-._".contains(&ch))
        {
            continue;
        }
        let effort = id.rsplit_once('-').filter(|(_, effort)| {
            matches!(
                *effort,
                "low" | "medium" | "high" | "xhigh" | "max" | "minimal" | "none"
            )
        });
        let key = effort.map_or(id, |(base, _)| base);
        let title = if effort.is_some() {
            label
                .rsplit_once(" (")
                .filter(|(_, suffix)| suffix.ends_with(')'))
                .map_or(label, |(title, _)| title)
        } else {
            label
        };
        let detail = if let Some(index) = details.iter().position(|model| model.value == key) {
            &mut details[index]
        } else {
            details.push(ModelChoiceDetail {
                value: key.into(),
                label: title.into(),
                description: String::new(),
                is_default: false,
                default_effort: None,
                supported_efforts: Vec::new(),
            });
            details.last_mut()?
        };
        if let Some((_, value)) = effort {
            let choice = ConfigOptionChoice {
                value: value.into(),
                label: match value {
                    "xhigh" => "Extra High".into(),
                    _ => format!("{}{}", value[..1].to_ascii_uppercase(), &value[1..]),
                },
            };
            if !detail
                .supported_efforts
                .iter()
                .any(|existing| existing.value == value)
            {
                detail.supported_efforts.push(choice.clone());
            }
            if !efforts.iter().any(|existing| existing.value == value) {
                efforts.push(choice);
            }
        }
    }
    if details.is_empty() {
        return None;
    }
    Some(AdapterModelCatalog {
        live_catalog: true,
        default_model_label: None,
        adapter_id: adapter_id.into(),
        models: details
            .iter()
            .map(|model| ConfigOptionChoice {
                value: model.value.clone(),
                label: model.label.clone(),
            })
            .collect(),
        model_details: details,
        efforts,
        default_context_window: 1_000_000,
    })
}

pub(crate) async fn delete_conversations(
    command: &str,
    profile: Option<&Path>,
    extra_env: &[(String, String)],
    ids: &HashSet<String>,
) -> Result<(), AcpError> {
    // The CLI also accepts ambiguous prefixes and cleaning rules. Only hand it
    // canonical, full UUIDs recorded by this session.
    if !ids
        .iter()
        .all(|id| uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == *id))
    {
        return Err(AcpError::InvalidProfile(
            "Antigravity cleanup requires full conversation IDs.".into(),
        ));
    }
    let listed = || async {
        let output = run_agy_checked(
            command,
            profile,
            extra_env,
            &["conversations", "list", "--limit", "0"],
        )
        .await?;
        if output.trim() == "No saved conversations found." {
            return Ok(HashSet::new());
        }
        let count = output
            .lines()
            .next()
            .and_then(|line| line.strip_prefix("Saved conversations: "))
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|count| count.parse::<usize>().ok());
        let listed: HashSet<_> = output
            .lines()
            .filter_map(|line| {
                let id = line.split_whitespace().next()?;
                uuid::Uuid::parse_str(id)
                    .ok()
                    .filter(|uuid| uuid.to_string() == id)
                    .map(|_| id.to_owned())
            })
            .collect();
        if count != Some(listed.len()) {
            return Err(AcpError::ProcessExited(
                "Unrecognized Antigravity conversation listing".into(),
            ));
        }
        Ok(listed)
    };
    let before = listed().await?;
    let pending: Vec<_> = ids.intersection(&before).map(String::as_str).collect();
    if pending.is_empty() {
        return Ok(());
    }
    for chunk in pending.chunks(32) {
        let mut args = vec!["conversations", "clean", "--yes"];
        args.extend_from_slice(chunk);
        run_agy_checked(command, profile, extra_env, &args).await?;
    }
    if !ids.is_disjoint(&listed().await?) {
        return Err(AcpError::ProcessExited(
            "Antigravity retained a conversation, which may still be open.".into(),
        ));
    }
    Ok(())
}

pub(crate) fn quota_windows(text: &str) -> Vec<QuotaWindow> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.trim().split('\t');
            let group = fields.next()?.trim();
            if group.is_empty() {
                return None;
            }
            let (kind, minutes) = match fields.next()?.trim() {
                "Five Hour Limit Remaining" => ("5h", 300),
                "Weekly Limit Remaining" => ("Weekly", 10_080),
                _ => return None,
            };
            let remaining_pct: f32 = fields.next()?.trim().strip_suffix('%')?.parse().ok()?;
            if !(0.0..=100.0).contains(&remaining_pct) {
                return None;
            }
            let resets_at = fields
                .next()
                .and_then(|value| chrono::DateTime::parse_from_rfc3339(value.trim()).ok())
                .map(|date| date.timestamp_millis())
                .filter(|timestamp| *timestamp > 0);
            Some(QuotaWindow {
                id: format!("{group}/{minutes}"),
                label: format!(
                    "{} · {}",
                    if kind == "5h" { "5-hour" } else { kind },
                    match group {
                        "Gemini Models" => "Gemini models",
                        "Claude and GPT models" => "Claude & GPT models",
                        _ => group,
                    }
                ),
                remaining_pct,
                resets_at,
                window_mins: Some(minutes),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temporary_cli_home_exposes_only_the_chosen_profile_and_preserves_it_on_drop() {
        let profile = tempfile::tempdir().unwrap();
        std::fs::write(profile.path().join("marker"), "private").unwrap();
        let home = cli_home(profile.path()).unwrap();
        assert_eq!(
            std::fs::read_to_string(home.path().join(".gemini/marker")).unwrap(),
            "private"
        );
        home.close().unwrap();
        assert_eq!(
            std::fs::read_to_string(profile.path().join("marker")).unwrap(),
            "private"
        );
    }

    #[tokio::test]
    async fn cleanup_rejects_prefixes_and_rules_before_launching_the_cli() {
        for id in ["12ab", "--older-than", ""] {
            let error = delete_conversations("unused", None, &[], &HashSet::from([id.to_owned()]))
                .await
                .unwrap_err();
            assert!(matches!(error, AcpError::InvalidProfile(_)));
        }
    }

    #[tokio::test]
    async fn a_login_request_on_stderr_is_distinct_from_empty_usage_output() {
        #[cfg(windows)]
        let (command, args) = (
            "cmd.exe",
            vec!["/d", "/c", "echo Authentication required. 1>&2"],
        );
        #[cfg(unix)]
        let (command, args) = ("sh", vec!["-c", "echo 'Authentication required.' >&2"]);
        assert!(matches!(
            run_agy_checked(command, None, &[], &args).await,
            Err(AcpError::AuthenticationRequired)
        ));
    }

    #[test]
    fn catalog_groups_cli_variants_into_acp_model_and_effort_choices() {
        let catalog = model_catalog("gemini-4-neon-high\tGemini 4 Neon (High)\ngemini-4-neon-medium\tGemini 4 Neon (Medium)\norchestrator-neon\tOrchestrator (Neon)", "antigravity").unwrap();
        assert_eq!(catalog.models[0].value, "gemini-4-neon");
        assert_eq!(
            catalog.model_details[0].supported_efforts[1].value,
            "medium"
        );
        assert_eq!(catalog.models[1].value, "orchestrator-neon");
    }

    #[test]
    fn usage_keeps_provider_groups_and_drops_epoch_reset() {
        let windows = quota_windows(
            "Gemini Models\tWeekly Limit Remaining\t83.5%\t2026-12-03T08:00:00Z\nClaude and GPT models\tFive Hour Limit Remaining\t100%\t1970-01-01T00:00:00Z\nignored\tWeekly Limit Remaining\tNaN",
        );
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].remaining_pct, 83.5);
        assert_eq!(windows[1].window_mins, Some(300));
        assert_eq!(windows[1].resets_at, None);
    }
}
