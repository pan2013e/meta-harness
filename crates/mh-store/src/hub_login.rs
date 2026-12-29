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
                "SELECT lower(hex(credential_id)) FROM passkeys WHERE origin=?1 AND inactive=0 ORDER BY 1",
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

    /// Called by the host command while the Hub is offline. Replacement
    /// invalidates a previous invitation without changing any credential.
    pub fn begin_hub_recovery(
        &self,
        origin: &str,
        digest: &str,
        now: u64,
    ) -> Result<(), StoreError> {
        let expires = now
            .checked_add(600)
            .ok_or_else(|| StoreError::Conflict("Invalid recovery time.".into()))?;
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        change_locked_policy(&tx, None, false)?;
        tx.execute(
            "INSERT INTO hub_recovery(singleton,origin,digest,expires_at) VALUES(1,?1,?2,?3)",
            params![origin, digest, expires],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn hub_recovery_valid(
        &self,
        origin: &str,
        digest: &str,
        now: u64,
    ) -> Result<bool, StoreError> {
        Ok(self.conn()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM hub_recovery WHERE origin=?1 AND digest=?2 AND expires_at>?3)",
            params![origin,digest,now],|row|row.get(0),
        )?)
    }

    /// Only a successful registration consumes the grant. A failure must
    /// leave every existing device, credential and label unchanged.
    pub fn complete_hub_recovery(
        &self,
        origin: &str,
        digest: &str,
        now: u64,
        id: &[u8],
        credential: &str,
        label: Option<&str>,
    ) -> Result<HubLoginPolicy, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if tx.execute(
            "DELETE FROM hub_recovery WHERE origin=?1 AND digest=?2 AND expires_at>?3",
            params![origin, digest, now],
        )? != 1
        {
            return Err(StoreError::Conflict(
                "Invalid or expired recovery link.".into(),
            ));
        }
        tx.execute("UPDATE passkeys SET inactive=1 WHERE origin=?1", [origin])?;
        Self::insert_passkey(&tx, origin, id, credential, label)?;
        let policy = change_locked_policy(&tx, Some(origin), false)?;
        tx.commit()?;
        Ok(policy)
    }

    pub fn disable_passkey_only(&self) -> Result<(), StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        change_locked_policy(&tx, None, true)?;
        tx.commit()?;
        Ok(())
    }
}

fn change_locked_policy(
    tx: &rusqlite::Transaction<'_>,
    origin: Option<&str>,
    disable: bool,
) -> Result<HubLoginPolicy, StoreError> {
    let policy = tx.query_row(
        "UPDATE hub_login_policy SET generation=generation+1,
            passkey_origin=CASE WHEN ?1 THEN NULL ELSE coalesce(?2,passkey_origin) END
         WHERE singleton=1 AND passkey_origin IS NOT NULL
         RETURNING generation,passkey_origin",
        params![disable, origin],
        |row| {
            Ok(HubLoginPolicy {
                generation: row.get(0)?,
                passkey_origin: row.get(1)?,
            })
        },
    )?;
    tx.execute("DELETE FROM remembered_devices", [])?;
    tx.execute("DELETE FROM hub_recovery", [])?;
    Ok(policy)
}

#[cfg(test)]
mod tests {
    use crate::Store;

    const HUB: &str = "https://hub.example";
    const OTHER: &str = "https://other.example";

    #[test]
    fn recovery_is_scoped_one_use_and_keeps_all_old_labels_even_at_capacity() {
        let store = Store::open_in_memory().unwrap();
        let digest = "ab".repeat(32);
        assert!(store.begin_hub_recovery(OTHER, &digest, 100).is_err());
        store
            .register_passkey(HUB, &[1], "original", Some("Original"))
            .unwrap();
        store.require_passkeys(HUB, 0, &["01".into()]).unwrap();
        for i in 1..=32 {
            store
                .register_passkey(OTHER, &[i], "inactive after recovery", Some("Saved label"))
                .unwrap();
        }
        store.begin_hub_recovery(OTHER, &digest, 100).unwrap();
        assert!(!store.hub_recovery_valid(HUB, &digest, 101).unwrap());
        assert!(
            !store
                .hub_recovery_valid(OTHER, &"ef".repeat(32), 101)
                .unwrap()
        );
        assert!(!store.hub_recovery_valid(OTHER, &digest, 700).unwrap());
        assert!(
            store
                .complete_hub_recovery(OTHER, &digest, 700, &[33], "late", None)
                .is_err()
        );
        assert_eq!(store.passkeys(OTHER).unwrap().len(), 32);
        assert!(store.hub_login_policy().unwrap().permits_origin(HUB));
        let second = "cd".repeat(32);
        store.begin_hub_recovery(OTHER, &second, 701).unwrap();
        assert!(
            store
                .complete_hub_recovery(OTHER, &second, 702, &[1], "duplicate", None)
                .is_err()
        );
        assert_eq!(store.passkeys(OTHER).unwrap().len(), 32);
        assert!(store.hub_recovery_valid(OTHER, &second, 703).unwrap());
        let policy = store
            .complete_hub_recovery(OTHER, &second, 704, &[33], "new", Some("New device"))
            .unwrap();
        assert!(!policy.permits_origin(HUB));
        assert!(policy.permits_origin(OTHER));
        assert_eq!(store.passkeys(HUB).unwrap(), ["original"]);
        assert_eq!(store.passkeys(OTHER).unwrap(), ["new"]);
        assert_eq!(store.passkey_summaries(OTHER).unwrap().len(), 1);
        let saved: i64 = store
            .conn()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM passkeys JOIN passkey_metadata USING(origin,credential_id)
             WHERE origin=?1 AND inactive=1 AND label='Saved label'",
                [OTHER],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(saved, 32);
        assert!(
            store
                .complete_hub_recovery(OTHER, &second, 705, &[34], "again", None)
                .is_err()
        );
        assert!(
            !store
                .update_passkey(OTHER, &[1], "inactive after recovery", "changed")
                .unwrap()
        );
        assert!(!store.remove_passkey(OTHER, &[1]).unwrap());
    }

    #[test]
    fn a_new_recovery_link_and_disabling_passkey_only_mode_invalidate_previous_links() {
        let store = Store::open_in_memory().unwrap();
        store.register_passkey(HUB, &[1], "original", None).unwrap();
        store.require_passkeys(HUB, 0, &["01".into()]).unwrap();
        let first = "ab".repeat(32);
        let second = "cd".repeat(32);
        store.begin_hub_recovery(HUB, &first, 100).unwrap();
        store.begin_hub_recovery(HUB, &second, 101).unwrap();
        assert!(!store.hub_recovery_valid(HUB, &first, 102).unwrap());
        assert!(store.hub_recovery_valid(HUB, &second, 102).unwrap());
        store.disable_passkey_only().unwrap();
        assert!(!store.hub_recovery_valid(HUB, &second, 103).unwrap());
        assert_eq!(store.hub_login_policy().unwrap().passkey_origin, None);
        assert_eq!(store.passkeys(HUB).unwrap(), ["original"]);
    }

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
