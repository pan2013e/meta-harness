# Run scheduled jobs unattended and request approvals through self-hosted Web Push

The always-on Docker deployment can do agent work while the owner is away, but approval prompts currently show only in an open tab. Scheduled jobs start from a schedule only. Each run is a fresh session branched from the base branch and finishes as a session awaiting review. Jobs run under an unattended permission policy: a command that needs approval pauses the job and alerts the owner's paired devices through standard Web Push (VAPID). The owner approves inside the authenticated app, never from the notification itself. This keeps the existing promotion and approval boundaries intact, adds no third-party service, and limits notification payloads to an event type and IDs.

## Considered Options

- **GitHub polling or webhooks as triggers.** Deferred. Polling adds `gh` rate-limit and credential handling to an unattended loop, and webhooks need public ingress that Tailnet-only deployments lack. Schedules cover the main use cases first.
- **Automatic PRs or direct promotion.** Rejected as defaults. A run ends as a session awaiting review, and a draft PR is opt-in for each job, so nothing reaches the project checkout or the remote without the owner's choice.
- **Third-party push relays (ntfy, Telegram, Pushover).** Rejected. They send event metadata through another account, which conflicts with local-first operation. Web Push payloads pass through browser vendors' push services encrypted and carry no code or chat text.
- **One-tap Approve on the notification.** Rejected. Command approvals are high-risk. A lock-screen action could be tapped by mistake or by whoever holds the phone, and it would skip the authenticated card that shows the exact command. The notification may offer only low-risk actions such as dismiss and snooze.
- **Reusing the session's normal approval mode.** Rejected. Interactive modes assume someone is present to answer prompts. The unattended policy makes pause, notify, and time out explicit.
- **Unlimited quota use.** Rejected. Jobs start only while an adapter's remaining quota is above the owner's reserve, so background runs never take capacity meant for interactive work.

## Consequences

- Push subscriptions are tied to each device's login and are deleted when that device logs out or is revoked, so a revoked phone stops receiving alerts.
- iOS delivers Web Push only to the app installed on the Home Screen. Native CLI deployments over plain loopback HTTP fall back to notifications in an open tab, and the desktop app uses native notifications.
- Jobs on the desktop app and native CLI run only while the app is running, so missed runs follow the catch-up rule.
