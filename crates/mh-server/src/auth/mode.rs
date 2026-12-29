use super::AuthConfig;
use mh_store::StoreError;

impl AuthConfig {
    pub fn passkey_only(&self) -> bool {
        self.pairing_revoked.is_cancelled()
    }

    /// Only call after the owner has authorized this exact review. Keep a
    /// fixed lock order across the durable transition and live revocation.
    pub fn lock_to_passkeys(
        &self,
        origin: &str,
        generation: i64,
        reviewed: &[String],
    ) -> Result<(), StoreError> {
        let (store, _) = self
            .remembered
            .as_ref()
            .filter(|_| self.required && self.workspace_root.is_some())
            .ok_or_else(|| StoreError::Conflict("Passkeys require a container Hub.".into()))?;
        let mut policy = self
            .login_policy
            .lock()
            .map_err(|e| StoreError::Conflict(e.to_string()))?;
        self.replace_login_policy(&mut policy, || {
            store.require_passkeys(origin, generation, reviewed)
        })
    }

    pub(crate) fn replace_login_policy(
        &self,
        policy: &mut mh_store::HubLoginPolicy,
        change: impl FnOnce() -> Result<mh_store::HubLoginPolicy, StoreError>,
    ) -> Result<(), StoreError> {
        let mut sessions = self
            .sessions
            .lock()
            .map_err(|e| StoreError::Conflict(e.to_string()))?;
        *policy = change()?;
        self.pairing_revoked.cancel();
        for (_, session) in sessions.drain() {
            session.revoked.cancel();
        }
        self.ceremonies.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;

    #[tokio::test]
    async fn switching_to_passkeys_closes_existing_access_and_stays_locked_after_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("hub.sqlite");
        let token = generate_random_hex_token();
        let boot = || {
            let mut auth = AuthConfig::for_listener(
                "127.0.0.1:4410".parse().unwrap(),
                false,
                Some(token.clone()),
            )
            .unwrap();
            auth.workspace_root = Some(tmp.path().to_owned());
            auth.restore_remembered_devices(mh_store::Store::open(&path).unwrap(), true)
                .unwrap();
            auth
        };
        let auth = boot();
        let store = &auth.remembered.as_ref().unwrap().0;
        let host: Authority = "workspace.example".parse().unwrap();
        let origin = "https://workspace.example";
        store
            .register_passkey(origin, &[1], "fixture", None)
            .unwrap();
        let bearer = Request::builder()
            .header(header::HOST, host.as_str())
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(axum::body::Body::empty())
            .unwrap();
        let owner = auth.access(&bearer).unwrap();
        let mut requests = vec![];
        let mut sockets = vec![owner];
        for remember in [false, true] {
            let id = auth
                .new_session(DeviceOptions::default().login(
                    &host,
                    &header::HeaderMap::new(),
                    remember,
                    now() + 600,
                ))
                .unwrap();
            let req = Request::builder()
                .header(header::HOST, host.as_str())
                .header(header::COOKIE, format!("mh_session_4410={id}"))
                .body(axum::body::Body::empty())
                .unwrap();
            sockets.push(auth.access(&req).unwrap());
            requests.push(req);
        }
        assert!(auth.lock_to_passkeys(origin, 0, &[]).is_err());
        assert!(sockets.iter().all(|access| !access.is_expired()));
        assert!(auth.accepts_pairing_token(&token));
        auth.lock_to_passkeys(origin, 0, &["01".into()]).unwrap();
        for access in sockets {
            assert!(access.is_expired());
            assert!(!auth.preview_login_active(access.binding(), &host));
            tokio::time::timeout(Duration::from_millis(250), access.expires())
                .await
                .unwrap();
        }
        for config in [auth, boot()] {
            assert!(!config.accepts_pairing_token(&token));
            assert!(!config.authenticated(&bearer));
            assert!(requests.iter().all(|req| !config.authenticated(req)));
            let policy = config.login_policy.lock().unwrap();
            assert!(policy.permits_origin(origin));
            assert!(!policy.permits_origin("https://other.example"));
        }
    }
}
