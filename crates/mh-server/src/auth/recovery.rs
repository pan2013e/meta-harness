use super::{devices, generate_random_hex_token, now};
use mh_core::scoped_file;
use mh_store::{Store, StoreError};
use std::{fs::File, io, path::Path};
use webauthn_rs::prelude::{Url, WebauthnBuilder};

pub fn lock_hub_login(data_dir: &Path) -> io::Result<File> {
    let path = dunce::canonicalize(data_dir)?.join("hub-login.lock");
    let file = scoped_file::open_private_lock_file(&path)?;
    match file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "The Hub or a host command is running. Stop the Hub before changing sign-in.",
            ));
        }
        Err(std::fs::TryLockError::Error(error)) => return Err(error),
    }
    if scoped_file::file_identity(&file)?
        != scoped_file::file_identity(&scoped_file::open_read(&path)?)?
    {
        return Err(io::Error::other(
            "The Hub login lock changed during startup.",
        ));
    }
    Ok(file)
}

pub fn create_recovery_link(store: &Store, address: &str) -> Result<String, StoreError> {
    let invalid = || StoreError::Validation("Provide only the Hub's remote HTTPS origin.".into());
    let mut url = Url::parse(address).map_err(|_| invalid())?;
    let domain = url.domain().ok_or_else(invalid)?;
    if url.scheme() != "https"
        || domain
            .trim_end_matches('.')
            .eq_ignore_ascii_case("localhost")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid());
    }
    WebauthnBuilder::new(domain, &url)
        .and_then(|builder| builder.build())
        .map_err(|_| invalid())?;
    let token = generate_random_hex_token();
    store.begin_hub_recovery(
        &url.origin().ascii_serialization(),
        &devices::digest(&token),
        now(),
    )?;
    url.set_fragment(Some(&format!("recover={token}")));
    Ok(url.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_live_hub_and_a_host_command_cannot_own_the_same_data_directory() {
        let dir = tempfile::tempdir().unwrap();
        let running = lock_hub_login(dir.path()).unwrap();
        assert!(lock_hub_login(dir.path()).is_err());
        drop(running);
        let command = lock_hub_login(dir.path()).unwrap();
        assert!(lock_hub_login(dir.path()).is_err());
        drop(command);
        assert!(lock_hub_login(dir.path()).is_ok());
    }

    #[test]
    fn recovery_only_prints_a_fragment_for_an_exact_remote_https_origin() {
        let store = mh_store::Store::open_in_memory().unwrap();
        let origin = "https://hub.example";
        store.register_passkey(origin, &[1], "test", None).unwrap();
        store
            .require_passkeys(origin, 0, &["01".to_string()])
            .unwrap();
        for invalid in [
            "http://hub.example",
            "https://localhost",
            "https://127.0.0.1",
            "https://user@hub.example",
            "https://hub.example/path",
            "https://hub.example/?key=x",
            "https://hub.example/#existing",
        ] {
            assert!(create_recovery_link(&store, invalid).is_err());
        }
        assert_eq!(store.hub_login_policy().unwrap().generation, 1);
        let link = create_recovery_link(&store, "https://new.example:9443").unwrap();
        let code = link
            .strip_prefix("https://new.example:9443/#recover=")
            .unwrap();
        assert_eq!(code.len(), 48);
        assert!(
            store
                .hub_recovery_valid("https://new.example:9443", &devices::digest(code), now())
                .unwrap()
        );
        assert!(
            !store
                .hub_recovery_valid(origin, &devices::digest(code), now())
                .unwrap()
        );
    }
}
