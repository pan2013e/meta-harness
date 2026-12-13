use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{sync::Notify, time::Instant};

pub struct TurnActivity {
    started: Instant,
    uncertain_effects: AtomicBool,
    background_wait: AtomicBool,
    last_activity: AtomicU64,
    paused_waits: AtomicUsize,
    resumed: Notify,
}

impl Default for TurnActivity {
    fn default() -> Self {
        Self {
            started: Instant::now(),
            uncertain_effects: AtomicBool::new(false),
            background_wait: AtomicBool::new(false),
            last_activity: AtomicU64::new(0),
            paused_waits: AtomicUsize::new(0),
            resumed: Notify::new(),
        }
    }
}

impl TurnActivity {
    pub fn mark_uncertain_effects(&self) {
        self.uncertain_effects.store(true, Ordering::Release);
    }

    pub fn uncertain_effects(&self) -> bool {
        self.uncertain_effects.load(Ordering::Acquire)
    }

    pub fn record(&self) {
        let elapsed = self.started.elapsed().as_millis();
        self.last_activity
            .fetch_max(u64::try_from(elapsed).unwrap_or(u64::MAX), Ordering::AcqRel);
    }

    pub fn pause(self: &Arc<Self>) -> ActivityPause {
        self.paused_waits.fetch_add(1, Ordering::AcqRel);
        ActivityPause(Arc::clone(self))
    }

    pub(crate) fn wait_for_background(self: &Arc<Self>) -> ActivityPause {
        self.background_wait.store(true, Ordering::Release);
        self.pause()
    }

    pub fn waiting_for_background(&self) -> bool {
        self.background_wait.load(Ordering::Acquire)
    }

    pub(crate) fn background_is_quiet(&self, quiet: Duration) -> bool {
        // One pause belongs to the background wait. Other pauses represent
        // in-flight work such as a terminal, permission, or consult.
        self.paused_waits.load(Ordering::Acquire) == 1
            && (self.started + Duration::from_millis(self.last_activity.load(Ordering::Acquire)))
                .elapsed()
                >= quiet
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        future::Future,
        task::{Context, Poll, Waker},
    };

    const TIMEOUT: Duration = Duration::from_secs(5);

    #[tokio::test(start_paused = true)]
    async fn nested_pauses_restart_the_timeout_after_the_last_drop() {
        let activity = Arc::new(TurnActivity::default());
        let first = activity.pause();
        let second = activity.pause();
        let mut watchdog = std::pin::pin!(activity.wait_until_stalled(TIMEOUT));
        let mut cx = Context::from_waker(Waker::noop());
        assert_eq!(watchdog.as_mut().poll(&mut cx), Poll::Pending);

        drop(first);
        tokio::time::advance(TIMEOUT * 2).await;
        assert_eq!(watchdog.as_mut().poll(&mut cx), Poll::Pending);

        drop(second);
        assert_eq!(watchdog.as_mut().poll(&mut cx), Poll::Pending);
        tokio::time::advance(TIMEOUT - Duration::from_millis(1)).await;
        assert_eq!(watchdog.as_mut().poll(&mut cx), Poll::Pending);
        tokio::time::advance(Duration::from_millis(1)).await;
        assert_eq!(watchdog.as_mut().poll(&mut cx), Poll::Ready(()));
    }

    #[tokio::test(start_paused = true)]
    async fn an_unused_resume_notification_cannot_end_a_later_pause() {
        let activity = Arc::new(TurnActivity::default());
        drop(activity.pause());
        let held = activity.pause();
        let mut watchdog = std::pin::pin!(activity.wait_until_stalled(TIMEOUT));
        let mut cx = Context::from_waker(Waker::noop());
        assert_eq!(watchdog.as_mut().poll(&mut cx), Poll::Pending);
        tokio::time::advance(TIMEOUT * 2).await;
        assert_eq!(watchdog.as_mut().poll(&mut cx), Poll::Pending);
        drop(held);
        assert_eq!(watchdog.as_mut().poll(&mut cx), Poll::Pending);
        tokio::time::advance(TIMEOUT).await;
        assert_eq!(watchdog.as_mut().poll(&mut cx), Poll::Ready(()));
    }

    #[tokio::test(start_paused = true)]
    async fn zero_timeout_keeps_the_watchdog_disabled() {
        let activity = Arc::new(TurnActivity::default());
        let mut watchdog = std::pin::pin!(activity.wait_until_stalled(Duration::ZERO));
        let mut cx = Context::from_waker(Waker::noop());
        assert_eq!(watchdog.as_mut().poll(&mut cx), Poll::Pending);
        drop(activity.pause());
        tokio::time::advance(TIMEOUT * 2).await;
        assert_eq!(watchdog.as_mut().poll(&mut cx), Poll::Pending);
    }
}
