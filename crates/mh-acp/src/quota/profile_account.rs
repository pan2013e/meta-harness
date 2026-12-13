use std::{io::Read, path::Path};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::Value;

use crate::profile::profile_home;

fn read_json(root: &Path, filename: &str) -> Option<Value> {
    // Resolve aliases of the selected profile (such as macOS /var), while
    // keeping the individual profile file subject to the no-follow check.
    let root = dunce::canonicalize(root).ok()?;
    let mut data = Vec::new();
    let file = mh_core::scoped_file::open_read(&root.join(filename)).ok()?;
    file.take(2 * 1024 * 1024).read_to_end(&mut data).ok()?;
    serde_json::from_slice(&data).ok()
}

fn display_email(value: &Value) -> Option<String> {
    let email = value.as_str()?.trim();
    let (local, domain) = email.split_once('@')?;
    (!local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && email.len() <= 254
        && !email
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control()))
    .then(|| email.to_owned())
}

pub(super) fn codex_email(profile: Option<&Path>) -> Option<String> {
    let root = profile_home(profile, "CODEX_HOME", ".codex")?;
    let auth = read_json(&root, "auth.json")?;
    let jwt = auth["tokens"]["id_token"].as_str()?;
    // Claims are used only for the account label in Settings.
    let claims: Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(jwt.split('.').nth(1)?).ok()?).ok()?;
    display_email(&claims["email"])
        .or_else(|| display_email(&claims["https://api.openai.com/profile"]["email"]))
}

pub(super) fn claude_email(profile: Option<&Path>) -> Option<String> {
    let root = profile_home(profile, "CLAUDE_CONFIG_DIR", "")?;
    let config = read_json(&root, ".claude.json")?;
    display_email(&config["oauthAccount"]["emailAddress"])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn write_profile(root: &Path) {
        let claims = URL_SAFE_NO_PAD.encode(br#"{"email":"codex@example.test"}"#);
        let auth = json!({ "tokens": { "id_token": format!("header.{claims}.signature") } });
        std::fs::write(root.join("auth.json"), auth.to_string()).unwrap();
        std::fs::write(
            root.join(".claude.json"),
            json!({ "oauthAccount": { "emailAddress": "claude@example.test" } }).to_string(),
        )
        .unwrap();
    }

    #[test]
    fn reads_only_display_emails_from_the_selected_profile() {
        let dir = tempfile::tempdir().unwrap();
        write_profile(dir.path());
        assert_eq!(
            codex_email(Some(dir.path())).as_deref(),
            Some("codex@example.test")
        );
        assert_eq!(
            claude_email(Some(dir.path())).as_deref(),
            Some("claude@example.test")
        );
        assert!(display_email(&json!("secret\n@example.test")).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn resolves_profile_directory_aliases_without_following_profile_file_links() {
        use std::{fs, os::unix::fs::symlink};

        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("profile");
        fs::create_dir(&profile).unwrap();
        write_profile(&profile);
        let alias = dir.path().join("profile-alias");
        symlink(&profile, &alias).unwrap();

        assert_eq!(
            codex_email(Some(&alias)).as_deref(),
            Some("codex@example.test")
        );
        assert_eq!(
            claude_email(Some(&alias)).as_deref(),
            Some("claude@example.test")
        );

        for filename in ["auth.json", ".claude.json"] {
            let external = dir.path().join(filename);
            let file = profile.join(filename);
            fs::rename(&file, &external).unwrap();
            symlink(&external, &file).unwrap();
        }
        assert_eq!(codex_email(Some(&alias)), None);
        assert_eq!(claude_email(Some(&alias)), None);
    }
}
