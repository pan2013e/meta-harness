use super::*;

#[tokio::test]
async fn a_host_recovery_registers_one_new_key_but_never_grants_a_login() {
    use reqwest::{StatusCode, header};
    use webauthn_authenticator_rs::{prelude::WebauthnAuthenticator, softpasskey::SoftPasskey};
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("auth.sqlite");
    let root = tmp.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let origin = "https://changed.example";
    let old = "https://previous.example";
    let code = {
        let _offline = mh_server::auth::lock_hub_login(tmp.path()).unwrap();
        let store = Store::open(&db).unwrap();
        store.register_passkey(old, &[1], "old", None).unwrap();
        store
            .register_passkey(origin, &[2], "unreviewed", Some("Previous device"))
            .unwrap();
        store.require_passkeys(old, 0, &["01".to_string()]).unwrap();
        let link = mh_server::auth::create_recovery_link(&store, origin).unwrap();
        link.split_once("#recover=").unwrap().1.to_owned()
    };
    let _running = mh_server::auth::lock_hub_login(tmp.path()).unwrap();
    let (base, engine, auth, server) =
        start_server_with_store(true, Some(root), false, Store::open(&db).unwrap()).await;
    let mut headers = header::HeaderMap::new();
    headers.insert(header::HOST, "changed.example".parse().unwrap());
    headers.insert(header::ORIGIN, origin.parse().unwrap());
    let client = reqwest::Client::builder()
        .default_headers(headers)
        .build()
        .unwrap();
    let post = |p: &str| client.post(format!("{base}/api/auth/{p}"));
    let owner = || client.get(format!("{base}/api/projects"));
    assert_eq!(
        owner().bearer_auth(&code).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post("session")
            .json(&json!({"token":code}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let start = || post("recovery/start").json(&json!({"code":code}));
    let options: Value = start()
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let mut device = SoftPasskey::new(true);
    let registration = device
        .do_registration(
            origin.parse().unwrap(),
            serde_json::from_value(options["options"].clone()).unwrap(),
        )
        .unwrap();
    let final_step =
        json!({"code":code,"id":options["id"],"credential":registration,"label":"Replacement"});
    let result = post("recovery/finish")
        .json(&final_step)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(
        !result
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .any(|v| v.to_str().unwrap().contains("; Path=/api/;"))
    );
    assert_eq!(
        owner().send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        start().send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post("recovery/finish")
            .json(&final_step)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert!(auth.passkey_only());
    let status: Value = client
        .get(format!("{base}/api/auth/status"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["passkey_only"], true);
    assert_eq!(status["authenticated"], false);
    assert_eq!(engine.store.passkeys(old).unwrap(), ["old"]);
    assert_eq!(engine.store.passkeys(origin).unwrap().len(), 1);
    let challenge: Value = post("passkey/login/start")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let assertion = device
        .do_authentication(
            origin.parse().unwrap(),
            serde_json::from_value(challenge["options"].clone()).unwrap(),
        )
        .unwrap();
    let login = post("passkey/login/finish")
        .json(&json!({"id":challenge["id"],"credential":assertion}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let cookie = login.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    owner()
        .header(header::COOKIE, cookie)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    server.abort();
}

#[tokio::test]
async fn only_a_fresh_passkey_login_at_the_reviewed_origin_survives_activation() {
    use futures_util::StreamExt;
    use reqwest::{StatusCode, header};
    use tokio_tungstenite::{
        connect_async,
        tungstenite::{Message, client::IntoClientRequest, protocol::frame::coding::CloseCode},
    };
    use webauthn_authenticator_rs::{prelude::WebauthnAuthenticator, softpasskey::SoftPasskey};

    let tmp = tempfile::tempdir().unwrap();
    let (base, engine, auth, server) = start_server_with_root(true, Some(tmp.path().into())).await;
    let origin = "https://workspace.example";
    let client = |host: &str| {
        let mut headers = header::HeaderMap::new();
        headers.insert(header::HOST, host.parse().unwrap());
        headers.insert(header::ORIGIN, format!("https://{host}").parse().unwrap());
        reqwest::Client::builder()
            .default_headers(headers)
            .build()
            .unwrap()
    };
    let hub = client("workspace.example");
    let other = client("other.example");
    let endpoint = |suffix: &str| format!("{base}/api/auth/{suffix}");
    let projects = format!("{base}/api/projects");
    let mut device = SoftPasskey::new(true);
    let mut old_cookie = String::new();
    for (host, url) in [(&hub, origin), (&other, "https://other.example")] {
        let login = host
            .post(endpoint("session"))
            .json(&json!({"token":auth.token,"remember":true}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let cookie = login.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        let options: Value = host
            .post(endpoint("passkey/register/start"))
            .header(header::COOKIE, cookie)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let registration = device
            .do_registration(
                url.parse().unwrap(),
                serde_json::from_value(options["options"].clone()).unwrap(),
            )
            .unwrap();
        host.post(endpoint("passkey/register/finish"))
            .header(header::COOKIE, cookie)
            .json(&json!({"id":options["id"],"credential":registration,"label":"Phone"}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        if url == origin {
            old_cookie = cookie.to_owned();
        }
    }
    let keys: Value = hub
        .get(endpoint("passkeys"))
        .header(header::COOKIE, &old_cookie)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let key_id = keys["passkeys"][0]["id"].as_str().unwrap().to_owned();
    let begin = || hub.post(endpoint("passkey/login/start")).send();
    let sign = |device: &mut SoftPasskey, options: Value| {
        let assertion = device
            .do_authentication(
                origin.parse().unwrap(),
                serde_json::from_value(options["options"].clone()).unwrap(),
            )
            .unwrap();
        json!({"id":options["id"],"credential":assertion})
    };
    let pending = sign(
        &mut device,
        begin()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap(),
    );
    let mut sockets = Vec::new();
    for (header, value) in [
        (header::COOKIE, old_cookie.clone()),
        (header::AUTHORIZATION, format!("Bearer {}", auth.token)),
    ] {
        let mut request = format!("{}/api/ws", base.replacen("http://", "ws://", 1))
            .into_client_request()
            .unwrap();
        let headers = request.headers_mut();
        headers.insert(header::HOST, "workspace.example".parse().unwrap());
        headers.insert(header::ORIGIN, origin.parse().unwrap());
        headers.insert(header, value.parse().unwrap());
        sockets.push(connect_async(request).await.unwrap().0);
    }
    auth.lock_to_passkeys(origin, 0, &[key_id]).unwrap();
    for mut socket in sockets {
        let frame = tokio::time::timeout(Duration::from_secs(2), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(matches!(frame, Message::Close(Some(frame)) if frame.code == CloseCode::Policy));
    }
    assert_eq!(
        hub.get(&projects)
            .header(header::COOKIE, old_cookie)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        hub.get(&projects)
            .bearer_auth(&auth.token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        hub.post(endpoint("session"))
            .json(&json!({"token":auth.token}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        hub.post(endpoint("passkey/login/finish"))
            .json(&pending)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        other
            .post(endpoint("passkey/login/start"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        engine
            .store
            .passkeys("https://other.example")
            .unwrap()
            .len(),
        1
    );
    let proof = sign(
        &mut device,
        begin()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap(),
    );
    let login = hub
        .post(endpoint("passkey/login/finish"))
        .json(&proof)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let cookie = login.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    hub.get(&projects)
        .header(header::COOKIE, cookie)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        hub.post(endpoint("verify"))
            .header(header::COOKIE, cookie)
            .json(&json!({"token":auth.token}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    server.abort();
}

#[tokio::test]
async fn pairing_enabled_accepts_the_configured_token_for_api_login_and_verification() {
    use reqwest::{StatusCode, header};

    let tmp = tempfile::tempdir().unwrap();
    let (base, _, auth, server) = start_server_with_root(true, Some(tmp.path().into())).await;
    let mut headers = header::HeaderMap::new();
    headers.insert(header::HOST, "workspace.example".parse().unwrap());
    headers.insert(header::ORIGIN, "https://workspace.example".parse().unwrap());
    let client = reqwest::Client::builder()
        .default_headers(headers)
        .build()
        .unwrap();
    assert!(auth.issue_launch_code().is_none());
    for (token, status) in [
        (auth.token.as_str(), StatusCode::OK),
        ("incorrect", StatusCode::UNAUTHORIZED),
    ] {
        let projects = client
            .get(format!("{base}/api/projects"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(projects.status(), status);
        let login = client
            .post(format!("{base}/api/auth/session"))
            .json(&json!({"token": token}))
            .send()
            .await
            .unwrap();
        assert_eq!(login.status(), status);
        // Login throttling may set a device marker even on a failed attempt.
        let sessions = login
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|value| value.to_str().unwrap())
            .filter(|value| value.contains("; Path=/api/;"))
            .collect::<Vec<_>>();
        assert_eq!(sessions.len(), usize::from(status.is_success()));
        if status.is_success() {
            let cookie = sessions[0].split(';').next().unwrap();
            for (proof, expected) in [
                (token, StatusCode::OK),
                ("incorrect", StatusCode::UNAUTHORIZED),
            ] {
                let verification = client
                    .post(format!("{base}/api/auth/verify"))
                    .header(header::COOKIE, cookie)
                    .json(&json!({"token":proof}))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(verification.status(), expected);
            }
        }
    }
    server.abort();
}

#[tokio::test]
async fn paired_browser_enrolls_and_logs_in_with_a_one_use_passkey_challenge() {
    use reqwest::{StatusCode, header};
    use webauthn_authenticator_rs::{prelude::WebauthnAuthenticator, softpasskey::SoftPasskey};

    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let (base, _, auth, server) = start_server_with_root(true, Some(root.clone())).await;
    let origin = "https://workspace.example";
    let mut headers = header::HeaderMap::new();
    headers.insert(header::HOST, "workspace.example".parse().unwrap());
    headers.insert(header::ORIGIN, origin.parse().unwrap());
    let client = reqwest::Client::builder()
        .default_headers(headers)
        .build()
        .unwrap();
    let post = |path: &str| client.post(format!("{base}/api/auth/{path}"));
    let session_cookie = |resp: &reqwest::Response| {
        resp.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned()
    };
    let enroll = "passkey/register/start";
    assert_eq!(
        post(enroll).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let paired = post("session")
        .json(&json!({"token":auth.token}))
        .send()
        .await
        .unwrap();
    let cookie = session_cookie(&paired);
    let options: Value = post(enroll)
        .header(header::COOKIE, &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mut device = SoftPasskey::new(true);
    let registration = device
        .do_registration(
            origin.parse().unwrap(),
            serde_json::from_value(options["options"].clone()).unwrap(),
        )
        .unwrap();
    let finish = json!({"id":options["id"], "credential":registration, "label":"Phone"});
    post("passkey/register/finish")
        .header(header::COOKIE, &cookie)
        .json(&finish)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let challenge: Value = post("passkey/login/start")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let assertion = device
        .do_authentication(
            origin.parse().unwrap(),
            serde_json::from_value(challenge["options"].clone()).unwrap(),
        )
        .unwrap();
    let proof = json!({"id":challenge["id"], "credential":assertion, "remember":true});
    let signed_in = post("passkey/login/finish")
        .json(&proof)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(
        signed_in.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .contains("Max-Age=2592000")
    );
    let new_cookie = session_cookie(&signed_in);
    assert_ne!(cookie, new_cookie);
    assert_eq!(
        post("passkey/login/finish")
            .json(&proof)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let list = || {
        client
            .get(format!("{base}/api/fs/list"))
            .header(header::COOKIE, &new_cookie)
    };
    let folders: Value = list().send().await.unwrap().json().await.unwrap();
    assert_eq!(folders["entries"].as_array().unwrap().len(), 1);
    assert_eq!(folders["entries"][0]["path"], json!(root));
    let mkdir = || {
        client
            .post(format!("{base}/api/fs/mkdir"))
            .header(header::COOKIE, &new_cookie)
    };
    let created: Value = mkdir()
        .json(&json!({"parent":root,"name":"New project"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(created["path"], json!(root.join("New project")));
    assert!(root.join("New project").is_dir());
    for (parent, name, expected) in [
        (root.as_path(), "New project", StatusCode::CONFLICT),
        (root.as_path(), "../escape", StatusCode::BAD_REQUEST),
        (root.parent().unwrap(), "escape", StatusCode::FORBIDDEN),
    ] {
        let response = mkdir()
            .json(&json!({"parent":parent,"name":name}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
    }
    assert_eq!(
        list()
            .query(&[("path", root.parent().unwrap())])
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let denied = client
        .post(format!("{base}/api/projects"))
        .header(header::COOKIE, &new_cookie)
        .json(&json!({"root_path":root.parent()}))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    let logout = post("logout")
        .header(header::COOKIE, &new_cookie)
        .send()
        .await
        .unwrap();
    assert!(
        logout.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .contains("Max-Age=0")
    );
    assert_eq!(
        list().send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    post(enroll)
        .header(header::COOKIE, &cookie)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let keys_url = format!("{base}/api/auth/passkeys");
    assert_eq!(
        client.get(&keys_url).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    // WebKit omits Origin on ordinary same-origin GETs.
    let listed: Value = reqwest::Client::new()
        .get(&keys_url)
        .header(header::HOST, "workspace.example")
        .header(header::COOKIE, &cookie)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let key = &listed["passkeys"][0];
    assert_eq!(key["label"], "Phone");
    assert!(key["created_at"].is_number() && key["last_used_at"].is_number());
    assert!(key.get("credential").is_none());
    let id = key["id"].as_str().unwrap();
    let delete = || {
        client
            .delete(format!("{keys_url}/{id}"))
            .header(header::COOKIE, &cookie)
    };
    assert_eq!(
        delete()
            .json(&json!({"token":"incorrect"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        client
            .delete(format!("{keys_url}/{id}"))
            .bearer_auth(&auth.token)
            .header(header::HOST, "other.example")
            .header(header::ORIGIN, "https://other.example")
            .json(&json!({"token":auth.token}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );

    let outstanding: Value = post("passkey/login/start")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let pending_assertion = device
        .do_authentication(
            origin.parse().unwrap(),
            serde_json::from_value(outstanding["options"].clone()).unwrap(),
        )
        .unwrap();
    let removal: Value = post(&format!("passkeys/{id}/remove/start"))
        .header(header::COOKIE, &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let assertion = device
        .do_authentication(
            origin.parse().unwrap(),
            serde_json::from_value(removal["options"].clone()).unwrap(),
        )
        .unwrap();
    delete()
        .json(&json!({"id":removal["id"],"credential":assertion}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        post("passkey/login/finish")
            .json(&json!({"id":outstanding["id"],"credential":pending_assertion}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post("passkey/login/start").send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    server.abort();
}

#[tokio::test]
async fn lan_auth_guard_enforces_bearer_token() {
    let (base_url, switch, auth, srv) = start_test_server(true).await;
    let http = reqwest::Client::new();

    let unauth = http
        .get(format!("{base_url}/api/projects"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);

    let authed = http
        .get(format!("{base_url}/api/projects"))
        .bearer_auth(&auth.token)
        .send()
        .await
        .unwrap();
    assert_eq!(authed.status(), reqwest::StatusCode::OK);

    let projects_url = format!("{base_url}/api/projects");
    let query_only = http
        .get(&projects_url)
        .query(&[("token", &auth.token)])
        .send()
        .await
        .unwrap();
    assert_eq!(query_only.status(), reqwest::StatusCode::UNAUTHORIZED);

    let paired = http
        .post(format!("{base_url}/api/auth/session"))
        .header(
            reqwest::header::ORIGIN,
            base_url.replacen("http://", "https://", 1),
        )
        .json(&json!({"token": auth.token}))
        .send()
        .await
        .unwrap();
    assert_eq!(paired.status(), reqwest::StatusCode::OK);
    assert_eq!(
        paired.headers()[reqwest::header::CACHE_CONTROL],
        "private, no-store"
    );
    let cookie = paired.headers()[reqwest::header::SET_COOKIE]
        .to_str()
        .unwrap();
    assert!(!cookie.contains(&auth.token));
    assert!(cookie.contains("Path=/api/; HttpOnly; SameSite=Strict; Secure"));
    let session_cookie = cookie.split(';').next().unwrap();
    let paired_projects = http
        .get(&projects_url)
        .header(reqwest::header::COOKIE, session_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(paired_projects.status(), reqwest::StatusCode::OK);
    let bootstrap_url = format!("{base_url}/api/auth/status?view=workspace");
    let guest: Value = http
        .get(&bootstrap_url)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(guest["authenticated"], false);
    assert!(guest.get("workspace").is_none());
    let authenticated = http
        .get(&bootstrap_url)
        .header(reqwest::header::COOKIE, session_cookie)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        authenticated.headers()[reqwest::header::CACHE_CONTROL],
        "private, no-store"
    );
    let bootstrap: Value = authenticated.json().await.unwrap();
    assert_eq!(bootstrap["authenticated"], true);
    assert!(bootstrap["workspace"]["projects"].is_array());
    assert!(bootstrap["workspace"]["sessions"].is_array());
    assert!(bootstrap["workspace"]["probes"].is_array());
    let health_url = format!("{base_url}/api/health?refresh_git=true");
    let guest_health = http.get(&health_url).send().await.unwrap();
    assert_eq!(guest_health.status(), reqwest::StatusCode::OK);
    assert_eq!(
        guest_health.json::<Value>().await.unwrap(),
        json!({"status":"ok"})
    );
    let owner_health: Value = http
        .get(&health_url)
        .header(reqwest::header::COOKIE, session_cookie)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    for result in [&owner_health, &bootstrap["workspace"]] {
        assert!(result["git_available"].is_boolean());
        assert!(result["git_version"].is_string() || result["git_version"].is_null());
    }
    let blocked_origin = http
        .get(&projects_url)
        .header(reqwest::header::COOKIE, session_cookie)
        .header("Sec-Fetch-Site", "cross-site")
        .send()
        .await
        .unwrap();
    assert_eq!(blocked_origin.status(), reqwest::StatusCode::FORBIDDEN);

    let bridge = http
        .post(format!("{base_url}/internal/mcp"))
        .json(&json!({"action":"list"}))
        .send()
        .await
        .unwrap();
    assert_eq!(bridge.status(), reqwest::StatusCode::NOT_FOUND);

    switch.supervisor.shutdown_all().await;
    srv.abort();
}

#[tokio::test]
async fn remote_device_management_and_sign_in_cooldown() {
    use reqwest::{StatusCode, header};
    let tmp = tempfile::tempdir().unwrap();
    let (base, _, auth, server) =
        start_server_with_root(true, Some(tmp.path().to_path_buf())).await;
    let mut headers = header::HeaderMap::new();
    headers.insert(header::HOST, "workspace.example".parse().unwrap());
    let client = reqwest::Client::builder()
        .default_headers(headers)
        .build()
        .unwrap();
    let pair = || client.post(format!("{base}/api/auth/session"));
    let devices = format!("{base}/api/auth/devices");
    let mut cookies = Vec::new();
    for remember in [false, true] {
        let response = pair()
            .json(&json!({"token":auth.token, "remember":remember, "time_zone":"Europe/Paris"}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
        assert_eq!(cookie.contains("Max-Age="), remember);
        cookies.push(cookie.split(';').next().unwrap().to_owned());
    }
    let get_devices = |i: usize| client.get(&devices).header(header::COOKIE, &cookies[i]);
    let listed: Value = get_devices(0).send().await.unwrap().json().await.unwrap();
    let entries = listed["devices"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["current"], true);
    let other = &entries[1];
    assert_eq!(other["location"], "Europe/Paris (time zone)");
    assert!(other.get("token_hash").is_none());
    let revoke = format!("{devices}/{}", other["id"].as_str().unwrap());
    std::fs::write(tmp.path().join("fixture.html"), "<p>Fixture</p>").unwrap();
    let project: Value = client
        .post(format!("{base}/api/projects"))
        .header(header::COOKIE, &cookies[1])
        .json(&json!({"root_path":tmp.path()}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let project_id = project["project"]["id"].as_str().unwrap();
    let session: Value = client
        .post(format!("{base}/api/projects/{project_id}/sessions"))
        .header(header::COOKIE, &cookies[1])
        .json(&json!({"members":[],"isolation_mode":"shared_cwd"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = session["session"]["id"].as_str().unwrap();
    let file = client
        .head(format!(
            "{base}/api/sessions/{sid}/files/fixture.html?preview=true"
        ))
        .header(header::COOKIE, &cookies[1])
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let preview = format!(
        "{base}/preview/{sid}/{}/fixture.html",
        file.headers()["x-meta-harness-preview"].to_str().unwrap()
    );
    client
        .get(&preview)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    client
        .delete(revoke)
        .header(header::COOKIE, &cookies[0])
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        get_devices(1).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        client.get(preview).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    for n in 1..=5 {
        let res = pair()
            .json(&json!({"token":"incorrect"}))
            .send()
            .await
            .unwrap();
        assert_eq!(
            res.status(),
            if n == 5 {
                StatusCode::TOO_MANY_REQUESTS
            } else {
                StatusCode::UNAUTHORIZED
            }
        );
    }
    let cooldown = pair()
        .json(&json!({"token":auth.token}))
        .send()
        .await
        .unwrap();
    assert_eq!(cooldown.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(cooldown.headers().contains_key(header::RETRY_AFTER));
    assert_eq!(
        client
            .get(&devices)
            .bearer_auth(&auth.token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        client
            .post(format!("{base}/api/auth/passkey/login/start"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    get_devices(0)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    server.abort();
}
