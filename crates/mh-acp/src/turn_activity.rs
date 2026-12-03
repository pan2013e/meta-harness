use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{sync::Notify, time::Instant};

pub struct TurnActivity {
    started: Instant,
    last_activity: AtomicU64,
    paused_waits: AtomicUsize,
    resumed: Notify,
}

impl Default for TurnActivity {
    fn default() -> Self {
        Self {
            started: Instant::now(),
            last_activity: AtomicU64::new(0),
            paused_waits: AtomicUsize::new(0),
            resumed: Notify::new(),
        }
    }
}

impl TurnActivity {
    pub fn record(&self) {
        let elapsed = self.started.elapsed().as_millis();
        self.last_activity
            .fetch_max(u64::try_from(elapsed).unwrap_or(u64::MAX), Ordering::AcqRel);
    }

    pub fn pause(self: &Arc<Self>) -> ActivityPause {
        self.paused_waits.fetch_add(1, Ordering::AcqRel);
        ActivityPause(Arc::clone(self))
    }

    pub async fn wait_until_stalled(&self, timeout: Duration) {
        if timeout.is_zero() {
            std::future::pending::<()>().await;
        }
        // A single watchdog owns this waiter. The notify permit survives a resume
        // between checking the counter and awaiting the notification.
        loop {
            if self.paused_waits.load(Ordering::Acquire) > 0 {
                self.resumed.notified().await;
                continue;
            }
            let last =
                self.started + Duration::from_millis(self.last_activity.load(Ordering::Acquire));
            let elapsed = last.elapsed();
            if let Some(remaining) = timeout.checked_sub(elapsed)
                && !remaining.is_zero()
            {
                // Bound each sleep so arbitrary config values cannot overflow Instant.
                tokio::time::sleep(remaining.min(Duration::from_secs(86_400))).await;
            } else if self.paused_waits.load(Ordering::Acquire) == 0
                && self.started + Duration::from_millis(self.last_activity.load(Ordering::Acquire))
                    == last
            {
                return;
            }
        }
    }
}

pub struct ActivityPause(Arc<TurnActivity>);

impl Drop for ActivityPause {
    fn drop(&mut self) {
        self.0.record();
        if self.0.paused_waits.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.0.resumed.notify_one();
        }
    }
}
