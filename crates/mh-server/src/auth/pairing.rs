use super::{
    AppState, AuthConfig, BrowserLaunchCode, Deployment, DeviceOptions, authority_from,
    forbidden_origin, generate_random_hex_token, issue_session, tokens_equal,
};
use axum::{
    Json,
    extract::{Request, State},
    http::{StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::json;
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

impl AuthConfig {
    pub(crate) fn accepts_pairing_token(&self, submitted: &str) -> bool {
        !self.passkey_only() && tokens_equal(submitted, &self.token)
    }

    /// Create a short-lived browser pairing code that cannot authorize API requests.
    pub fn issue_launch_code(&self) -> Option<String> {
        if !self.required || self.deployment() != Deployment::NativeCli {
            return None;
        }
        let token = generate_random_hex_token();
        *self.launch_code.lock().ok()? = Some(BrowserLaunchCode {
            token: token.clone(),
            expires: std::time::Instant::now() + std::time::Duration::from_secs(600),
        });
        Some(token)
    }

    fn redeem_launch_code(&self, submitted: &str) -> bool {
        let Ok(mut pending) = self.launch_code.lock() else {
            return false;
        };
        if pending
            .as_ref()
            .is_some_and(|code| code.expires <= std::time::Instant::now())
        {
            *pending = None;
        }
        if pending
            .as_ref()
            .is_some_and(|code| tokens_equal(submitted, &code.token))
        {
            pending.take();
            return true;
        }
        false
    }

    pub(super) fn valid_bearer(&self, req: &Request) -> bool {
        let mut values = req.headers().get_all(header::AUTHORIZATION).iter();
        values
            .next()
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split_once(' '))
            .is_some_and(|(scheme, value)| {
                scheme.eq_ignore_ascii_case("Bearer") && self.accepts_pairing_token(value)
            })
            && values.next().is_none()
    }
}
pub(super) fn valid_pairing_token(token: &str) -> bool {
    (24..=256).contains(&token.len()) && token.bytes().all(|byte| byte.is_ascii_graphic())
}

fn read_pairing_token(path: &Path) -> io::Result<String> {
    use std::io::Read;
    let parent = dunce::canonicalize(path.parent().unwrap_or(Path::new(".")))?;
    let path = parent.join(
        path.file_name()
            .ok_or_else(|| io::Error::other("Missing token file name"))?,
    );
    let file = mh_core::scoped_file::open_read(&path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if file.metadata()?.permissions().mode() & 0o077 != 0 {
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
    }
    let mut stored = String::new();
    file.take(259).read_to_string(&mut stored)?;
    let token = stored.trim_end_matches(['\r', '\n']);
    if stored.len() > 258 || !valid_pairing_token(token) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the saved pairing token must contain 24 to 256 printable ASCII characters without spaces",
        ));
    }
    Ok(token.to_owned())
}

/// Reuses the remote server's saved pairing token, or saves its generated token on first launch.
pub fn load_or_save_pairing_token(data_dir: &Path, generated: String) -> io::Result<String> {
    let path = data_dir.join("pairing-token");
    match read_pairing_token(&path) {
        Ok(token) => return Ok(token),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    fs::create_dir_all(data_dir)?;
    // Write a private, complete token before publishing it to concurrent readers.
    let mut staged = tempfile::NamedTempFile::new_in(data_dir)?;
    staged.write_all(generated.as_bytes())?;
    staged.as_file().sync_all()?;
    match staged.persist_noclobber(&path) {
        Ok(_) => Ok(generated),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
            read_pairing_token(&path)
        }
        Err(error) => Err(error.error),
    }
}

#[derive(Deserialize)]
pub struct AuthSessionRequest {
    pub token: String,
    #[serde(flatten)]
    device: DeviceOptions,
}

pub async fn create_auth_session(
    State(state): State<AppState>,
    request_headers: header::HeaderMap,
    uri: Uri,
    Json(body): Json<AuthSessionRequest>,
) -> Response {
    if !state.auth.required {
        return Json(json!({ "authenticated": true })).into_response();
    }
    let Some(authority) = authority_from(&uri, &request_headers) else {
        return forbidden_origin();
    };
    // A successful check and publication of its session must not straddle a mode change.
    let Ok(_policy) = state.auth.login_policy.lock() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    if !state.auth.accepts_pairing_token(&body.token) && !state.auth.redeem_launch_code(&body.token)
    {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "invalid access token" })),
        )
            .into_response();
    }
    issue_session(&state.auth, &authority, &request_headers, body.device)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_launch_code_only_pairs_once_and_cannot_authorize_requests() {
        let mut auth =
            AuthConfig::for_listener("127.0.0.1:4410".parse().unwrap(), false, None).unwrap();
        auth.required = true;
        let superseded = auth.issue_launch_code().unwrap();
        let code = auth.issue_launch_code().unwrap();
        let req = Request::builder()
            .header(header::AUTHORIZATION, format!("Bearer {code}"))
            .body(axum::body::Body::empty())
            .unwrap();
        assert!(!auth.authenticated(&req));
        assert!(!auth.redeem_launch_code(&superseded));
        assert!(auth.clone().redeem_launch_code(&code));
        assert!(!auth.redeem_launch_code(&code));

        let expired = auth.issue_launch_code().unwrap();
        auth.launch_code.lock().unwrap().as_mut().unwrap().expires = std::time::Instant::now();
        assert!(!auth.redeem_launch_code(&expired));
    }

    #[test]
    fn remote_pairing_token_survives_restart_and_can_be_rotated() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let initial = generate_random_hex_token();
        let next = generate_random_hex_token();
        let saved = load_or_save_pairing_token(&data, initial.clone()).unwrap();
        assert_eq!(saved, initial);
        assert_eq!(
            load_or_save_pairing_token(&data, next.clone()).unwrap(),
            initial
        );

        let path = data.join("pairing-token");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = path.metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0);
        }
        fs::remove_file(path).unwrap();
        assert_eq!(
            load_or_save_pairing_token(&data, next.clone()).unwrap(),
            next
        );
    }

    #[test]
    fn malformed_pairing_token_is_preserved_and_rejected() {
        let data = tempfile::tempdir().unwrap();
        let path = data.path().join("pairing-token");
        fs::write(&path, b"too-short").unwrap();

        let error =
            load_or_save_pairing_token(data.path(), generate_random_hex_token()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read(&path).unwrap(), b"too-short");
    }
}
