use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use mh_core::Session;
use tokio::sync::Mutex as AsyncMutex;

use super::review::{self, Review};
use crate::AppState;

// Managed changes invalidate immediately. This also bounds manual Git edits
// that did not emit an event, independently of the browser's refresh interval.
const REFRESH_INTERVAL: Duration = Duration::from_secs(30);
const RETAIN_FOR: Duration = Duration::from_secs(120);

#[derive(Clone, Default)]
pub(crate) struct ReviewCache {
    entries: Arc<Mutex<HashMap<String, Arc<Entry>>>>,
}

struct Entry {
    accessed: Instant,
    value: AsyncMutex<Option<CachedReview>>,
}

struct CachedReview {
    at: Instant,
    base: Option<String>,
    path: Option<String>,
    check: Option<serde_json::Value>,
    value: Option<Review>,
}

impl ReviewCache {
    pub(crate) fn invalidate(&self, id: &str) {
        self.entries
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(id);
    }

    pub(crate) fn invalidate_all(&self) {
        self.entries
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
    }

    pub(crate) async fn get(&self, state: &AppState, session: &Session) -> Option<Review> {
        let check = session
            .last_check_status
            .as_ref()
            .and_then(|check| serde_json::to_value(check).ok());
        let now = Instant::now();
        let entry = {
            let mut entries = self
                .entries
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            entries.retain(|_, entry| entry.accessed.elapsed() < RETAIN_FOR);
            entries
                .entry(session.id.clone())
                .or_insert_with(|| {
                    Arc::new(Entry {
                        accessed: now,
                        value: AsyncMutex::new(None),
                    })
                })
                .clone()
        };
        let mut cached = entry.value.lock().await;
        if let Some(current) = cached.as_ref().filter(|current| {
            current.at.elapsed() < REFRESH_INTERVAL
                && current.base == session.base_commit_sha
                && current.path == session.integration_wt_path
                && current.check == check
        }) {
            return current.value.clone();
        }
        let value = review::review(state, session).await.ok().flatten();
        *cached = Some(CachedReview {
            at: Instant::now(),
            base: session.base_commit_sha.clone(),
            path: session.integration_wt_path.clone(),
            check,
            value: value.clone(),
        });
        value
    }
}
