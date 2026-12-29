use crate::{Store, StoreError};
use rusqlite::{TransactionBehavior, params};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HubLoginPolicy {
    pub generation: i64,
    pub passkey_origin: Option<String>,
}

impl HubLoginPolicy {
    pub fn permits_origin(&self, origin: &str) -> bool {
        self.passkey_origin
            .as_deref()
            .is_none_or(|allowed| allowed == origin)
    }
}

impl Store {
    pub fn hub_login_policy(&self) -> Result<HubLoginPolicy, StoreError> {
        // A missing policy row is an error. Only migration enables pairing by default.
        Ok(self.conn()?.query_row(
            "SELECT generation, passkey_origin FROM hub_login_policy WHERE singleton=1",
            [],
            |row| {
                Ok(HubLoginPolicy {
                    generation: row.get(0)?,
                    passkey_origin: row.get(1)?,
                })
            },
        )?)
    }

    /// The server supplies the verified WebAuthn origin. Compare the exact
    /// reviewed credential set under the same write lock as the transition.
    pub fn require_passkeys(
        &self,
        origin: &str,
        generation: i64,
        reviewed: &[String],
    ) -> Result<HubLoginPolicy, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let keys = {
            let mut stmt = tx.prepare(
                "SELECT lower(hex(credential_id)) FROM passkeys WHERE origin=?1 ORDER BY 1",
            )?;
            let rows = stmt.query_map([origin], |row| row.get::<_, String>(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        let mut reviewed = reviewed.to_vec();
        reviewed.sort_unstable();
        if keys.is_empty() || keys != reviewed {
            return Err(StoreError::Conflict(
                "Review the current passkeys before continuing.".into(),
            ));
        }
        let next = generation
            .checked_add(1)
            .ok_or_else(|| StoreError::Conflict("The login generation is exhausted.".into()))?;
        if tx.execute(
            "UPDATE hub_login_policy SET passkey_origin=?1, generation=?2
             WHERE singleton=1 AND generation=?3 AND passkey_origin IS NULL",
            params![origin, next, generation],
        )? != 1
        {
            return Err(StoreError::Conflict(
                "The Hub sign-in policy changed.".into(),
            ));
        }
        tx.execute("DELETE FROM remembered_devices", [])?;
        tx.commit()?;
        Ok(HubLoginPolicy {
            generation: next,
            passkey_origin: Some(origin.to_owned()),
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::Store;

    const HUB: &str = "https://hub.example";
    const OTHER: &str = "https://other.example";

    #[test]
    fn activation_requires_the_current_nonempty_review_and_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("hub.sqlite");
        let store = Store::open(&db).unwrap();
        let initial = store.hub_login_policy().unwrap();
        assert!(store.require_passkeys(HUB, 0, &[]).is_err());
        store.register_passkey(HUB, &[1], "phone", None).unwrap();
        store.register_passkey(OTHER, &[1], "other", None).unwrap();
        let first = vec!["01".to_owned()];
        store.register_passkey(HUB, &[2], "tablet", None).unwrap();
        assert!(store.require_passkeys(HUB, 0, &first).is_err());
        let both = vec!["02".to_owned(), "01".to_owned()];
        assert!(store.require_passkeys(HUB, 1, &both).is_err());
        assert!(store.require_passkeys(OTHER, 0, &both).is_err());
        assert_eq!(store.hub_login_policy().unwrap(), initial);
        let policy = store.require_passkeys(HUB, 0, &both).unwrap();
        assert_eq!(policy.generation, 1);
        assert!(policy.permits_origin(HUB));
        assert!(!policy.permits_origin(OTHER));
        assert!(!policy.permits_origin("https://hub.example:8443"));
        assert!(store.require_passkeys(OTHER, 1, &first).is_err());
        drop(store);
        let store = Store::open(&db).unwrap();
        assert_eq!(store.hub_login_policy().unwrap(), policy);
        assert_eq!(store.passkeys(OTHER).unwrap(), ["other"]);
        assert_eq!(store.passkeys(HUB).unwrap().len(), 2);
    }

    #[test]
    fn changing_policy_and_revoking_remembered_devices_are_atomic() {
        let store = Store::open_in_memory().unwrap();
        store.register_passkey(HUB, &[1], "phone", None).unwrap();
        store.conn().unwrap().execute_batch(
            "INSERT INTO remembered_devices(token_hash,pairing_scope,device_id,authority,browser,os,created_at,last_seen_at,expires_at)
             VALUES ('hash','scope','phone','hub.example','Browser','OS',1,1,500);
             CREATE TRIGGER keep_device BEFORE DELETE ON remembered_devices
             BEGIN SELECT RAISE(ABORT,'test rollback'); END;",
        ).unwrap();
        let review = vec!["01".to_owned()];
        assert!(store.require_passkeys(HUB, 0, &review).is_err());
        assert_eq!(store.hub_login_policy().unwrap().passkey_origin, None);
        assert_eq!(store.restore_device_logins("scope", 10).unwrap().len(), 1);
        store
            .conn()
            .unwrap()
            .execute_batch("DROP TRIGGER keep_device")
            .unwrap();
        store.require_passkeys(HUB, 0, &review).unwrap();
        assert!(store.restore_device_logins("scope", 10).unwrap().is_empty());
    }
}
