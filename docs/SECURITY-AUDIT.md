# Security audit

## Current deployment boundaries

The deployment and permission descriptions here reflect the current implementation. The release notes and dated reviews below preserve the evidence from the versions they describe. [Remote deployment guide](REMOTE.md) · [Manual release checklist](RELEASE-CHECKLIST.md)

| Area | Current behavior |
| --- | --- |
| Owner access | Native access binds to loopback. The native CLI pairs the browser with a short-lived, single-use launch code and authenticates owner requests. Electron uses a token-protected loopback backend. Remote deployments require an isolated Linux container and owner authentication. All paired devices represent the same owner. The owner's Web Shell can access the container account's files and runs with Landlock signal restrictions. |
| Container deployment | Base Compose serves HTTPS on a host loopback port and uses a read-only root filesystem, dropped capabilities, and `no-new-privileges`. Loopback, Tailscale, and egress-proxy overrides remove the published port; `compose.egress.yaml` / `compose.egress-mihomo.yaml` move `app` onto an `internal: true` network bridged by a Squid or Mihomo sidecar so subprocesses cannot bypass the proxy or query external DNS directly. The opt-in FUSE override gives only the app access to `/dev/fuse`, adds `SYS_ADMIN`, and resets the app's security options so its mount helper can acquire that capability (apply any required confined AppArmor profile last). See [Deployment modes and security hardening](REMOTE.md#deployment-modes-and-security-hardening). |
| Worker and SSH scope | Linux Landlock limits container workers and their brokered terminals, while `SCOPED_ENV_ALLOWLIST` and `strip_ambient_credentials` strip unknown environment secrets and ambient `MH_*` configuration variables. When `MH_OUTBOUND_PROXY` is set in Docker, fail-closed mode defaults on (`MH_OUTBOUND_PROXY_FAIL_CLOSED=0` to opt out) and prompt `<client_time_zone>` / worker `TZ` align with the active proxy's detected egress region instead of leaking the browser's timezone. Turn paths and approved scopes still apply in Full access mode. Writable local linked checkouts use private Git state, with verified publication against the expected previous branch revision. SSH workspaces use system OpenSSH in batch mode with strict host-key checking. Container SSH requires operator opt-in and a working local FUSE mount. Remote commands execute with the SSH account's permissions, and an ACP member's SSH terminal requires an unrestricted writable turn. |
| Lifecycle and recovery | Archive and deletion close the affected terminals and wait for exit and SSH synchronization before removing worktrees. The shell wait has a ten-second limit. Cleanup keeps the checkout when safe shutdown or preservation cannot be confirmed. Detached or switched Git work is recovered separately from the session branch. Recovery refs and copies can contain private files or unpromoted work. |
| Previews | Workspace file requests enforce canonical path containment and check directory handles to reject substituted links. HTML preview grants bind the host, session, entry file, and originating login. Port previews are available in remote Docker for allowed loopback ports. The signed port grant binds the host, session, port, and originating login. Both grant types have a 30-minute maximum lifetime and use sandboxed documents. Port HTTP streams and WebSockets recheck the grant at least every ten seconds while active. |
| State and support exports | SQLite migration snapshots include committed WAL changes and require verification before migration. Rotation keeps the five most recent verified backups associated with the database. Cache cleanup preserves the snapshots. Backups, recovery copies, and settings exports can contain private state. Diagnostics provide selected status fields and up to 500 predefined process events with `Cache-Control: no-store`. The owner chooses whether to share the downloaded file. |

The disposable loopback SSH fixture and native FUSE jobs exercise integration behavior in Linux CI. Live vendor sign-ins, packaged desktop builds, and an operator's proxy and network configuration require their own verification. [Verification scope](RELEASE-CHECKLIST.md)

## 1.0 release review scope

The release review checks the documented behavior of owner access, worker permissions, checkout recovery, and cancellation. The automated suite uses disposable repositories, synthetic sign-in responses, and temporary profiles. Linux CI exercises a real FUSE mount and a loopback OpenSSH server. The Docker release jobs also build and test the tracked source as the image's ordinary user, then report the package inventory for each architecture.

The GitHub integration tests cover login ownership, cancellation, repository selection, and the default-off agent permission. A Windows check also cloned a public repository through the picker API. Live private-repository authorization depends on the signed-in account and organization policies. Review the requested scopes when connecting.

Treat this work as a review of specific controls and regressions. It does not establish that all deployments or third-party packages are free of security issues. The owner waived the manual soak for the first stable release. The [release checklist](RELEASE-CHECKLIST.md) records the remaining manual coverage.

### Container dependency inventory

The [0.32.2 packaging rehearsal](https://github.com/pan2013e/meta-harness/actions/runs/47385850766) built both images and ran the application and development checks after the final review fixes. Its inventory reported the following package records matching published advisories.

| Architecture | Image records with matches | Bundled npm records with matches |
| --- | ---: | ---: |
| AMD64 | 155 of 1,320 | 3 of 268 |
| ARM64 | 154 of 1,319 | 3 of 268 |

The inventories overlap. A package can match several advisories, and a match alone does not establish whether the affected code runs in this deployment. The separate web application install reported zero findings after the Monaco sanitizer update. The owner accepted the documented residual package matches for publication subject to release verification.

These numbers describe the rehearsal. Base images, provider tools, and advisory data can change between builds. For the published version, open its [Release build run](https://github.com/pan2013e/meta-harness/actions/workflows/release-build.yml) and consult the per-architecture job summaries and `image-audit-*` artifacts while available.

## GitHub account access

The GitHub sign-in belongs to the backend OS account. A paired owner can use that account through the local Web Shell. GitHub CLI manages authorization and can fall back to a plaintext configuration file, particularly in Docker. Treat the runtime volume and its backups as sensitive. GitHub authorization survives a Meta-Harness browser logout.

The owner can separately authorize eligible container agents. This deployment-wide choice defaults to off and stays outside settings imports. When enabled, an unrestricted local worker can use the GitHub identity and its repository permissions. Read-only access to CLI configuration can still confer write access on GitHub. Disable the switch before changing accounts if that authority should end. Revoking an app or credential on GitHub is necessary to invalidate any copies outside the workspace.

Native installations rely on OS account permissions. Commands on SSH hosts use the remote account's environment. See [GitHub setup](USAGE.md#connect-github).

## 0.31.0 · Upgrade and support data

- A migration snapshot contains private database records. Treat it like the live database, including when copying it off the machine. Restoring an older database can also restore older authentication state.
- Diagnostics use the workspace's owner access checks. The export accepts only selected status fields and predefined operational events. Free-form logs, credentials, environment variables, chat and trajectory bodies, filesystem paths, SSH targets, proxy hostnames, and detected egress timezones are excluded.
- Diagnostics are generated on request with `Cache-Control: no-store`. The user chooses whether to share the downloaded file. Review version, platform, timing, and usage counts before posting it publicly.

## 0.30.1 · Native Linux integration coverage

Linux CI requires a working FUSE mount and a real OpenSSH client/server round trip. The SSH test uses temporary host and client identities, a loopback listener, and an isolated repository. It checks host-key rejection, binary transfer, and worktree teardown. The deterministic server fixtures remain in the suite. Real provider sign-ins, platform packaging, and deployment checks belong to the [manual release checklist](RELEASE-CHECKLIST.md).

## 0.30.0 · Session lifetime and bounded activity

The three operational findings from the 0.24.0 review are addressed below. The dated reviews retain the evidence available at the time of each review.

| Area | Resolution | Remaining behavior |
| --- | --- | --- |
| Shell teardown | The server tracks reconnectable and one-shot terminals. Session and member cleanup stop the affected shells and wait for process exit and SSH cleanup before pruning. | A shutdown timeout blocks destructive cleanup. A disconnected shell can still reconnect during its normal grace period. |
| Long turns | Collapsed cards receive counters and a short activity summary. Only subscribed turns stream detail. REST reads use bounded pages, and the UI merges event IDs across reconnects and page boundaries. | Full exports still contain the stored history and can be large. Older clients need to subscribe and page explicitly. |
| Runtime retention | Queued and active tasks hold their chain state. Pending decisions, questions, consultations, checks, and active shells prevent premature reclamation. Idle runtime removal requires sole ownership under the registry lock. | The supervisor keeps detached worker services available independently of the chat runtime. Deleting a session retires its runtime and supervisor state. |

### Open findings

None of the three lifecycle findings above remain open. This is a focused update to the earlier review. The single-owner trust model, desktop limitations, and manual release checks still apply.

## 0.29.0 · Worker Git state and recovery

This release had six crates, including `mh-vfs`. The update covered checkout handling and permissions. The dependency scan results below remain tied to their original review dates.

- **Container workers.** A writable local linked checkout uses private Git refs, index, and objects. The host checks the expected checkout and branch, validates the accepted snapshot, imports objects, and updates the branch only if its prior revision still matches. The shared object directory is read-only to the worker. See the [decision record](adr/0001-private-worker-git-state.md).
- **Recovery.** A registered path can establish which checkout needs recovery. It cannot authorize an ordinary commit to a detached or unexpected branch. Preserve off-branch work separately and stop cleanup when preservation cannot be verified.
- **Permission checks.** Incomplete path reports must retain the usable paths for scope checks and cannot qualify for automatic Full access approval.
- **Limits.** The desktop app relies on cooperative harness behavior outside brokered operations. Linux container restrictions apply to local workers. SSH commands use the remote account's permissions. Worktree files remain live, including files used by background services. Virtual and SSH workspaces are Beta.

The regression suite exercises private commits, packed and loose objects, interrupted publication, scoped rollback, and detached checkout recovery. Local checks used Linux Landlock ABI 7, Linux FUSE, and Windows WinFsp. The SSH recovery tests in this milestone use the offline transport fixture. These checks do not establish a multi-user isolation boundary.

## December 4, 2026 · 0.24.0 source review

The recorded scope included the five Rust crates, the React client and its REST and WebSocket traffic, the Electron launcher, the container and deployment scripts, and the CI and release workflows. The review traced authentication and access revocation, ACP permissions and subprocess ownership, worktree and preview file access, SQLite storage, and the packaging and update paths. The Rust and TypeScript review checked request ownership across asynchronous boundaries, lifecycle cleanup, bounded I/O, state and rendering costs, and prompt assembly. The source baseline was `daa0272`.

| Area | Finding | Change |
| --- | --- | --- |
| Remembered command approvals | An approval request could carry a client-supplied rule key different from the pending invocation. The session button also preferred the one-time option. | Remembering a rule requires the session approval option and the exact key generated for the pending command. The UI uses that option. |
| Port preview revocation | A long HTTP response could continue after its signed preview grant became invalid. WebSocket previews already rechecked their grants. | Both HTTP bodies and upgraded connections recheck the session, grant, and login at least every ten seconds while active. |
| Project deletion | The FTS5 index kept copies of deleted project briefs and summaries after its source rows were removed. | The deletion transaction removes the project's search rows. A migration removes old orphaned rows. This is logical deletion, with the same file and backup retention as the rest of SQLite. |
| ACP transport | A single stdout or stderr line had no read size limit, and diagnostic logging could print unparsed stdout. | The reader caps a JSON-RPC frame at 32 MiB, clips each retained stderr line to 8 KiB of input, and logs only the size of discarded non-JSON output. |
| File preview on slow links | The text viewer downloaded up to 24 MiB before enforcing its 1 MiB display limit. | The preview route rejects oversized text before sending it. Downloads and the existing limits for HTML previews, images, and PDFs keep their normal paths. |
| Terminal on slow links | An upgraded socket with a stalled shell could disable its startup watchdog. | The watchdog keeps running across WebSocket upgrade and rearms on server frames. |
| Message retries | A lost acknowledgement could lead the browser to submit an already accepted draft as a new turn. | Retrying the same draft reuses its message ID. The service serializes requests with that ID within the session, returns the stored result, and completes accepted routing independently of the HTTP connection. |
| Model context | Direct replies could receive the initiating message both in the task and in the chat transcript. A single oversized trajectory event could also exceed the peer page budget. | Direct turns include the initiating text in the task and still advance the history cursor. Peer trajectory pages report omitted oversized events and retain the original record for the workspace UI. |

The three lifecycle findings from this review are tracked in the 0.30.0 update above.

### Evidence and limits

- GPT‑6.2 Astra High performed a read-only source review across the repository. Local deterministic tests cover preview access and cutoff, message retries, terminal startup, project-memory deletion, trajectory budget and pagination, and other ordinary workflows. This review did not measure paid model inference or throughput on a production slow link.
- Both application npm lockfiles returned zero matches in `npm audit`. An [OSV batch query](https://google.github.io/osv.dev/api/#batched-query) of 608 locked Rust registry entries returned three unmaintained-package notices. [`chrono`](https://rustsec.org/advisories/RUSTSEC-2026-0543.html) · [`number_prefix`](https://rustsec.org/advisories/RUSTSEC-2025-0119.html) · [`paste`](https://rustsec.org/advisories/RUSTSEC-2024-0436.html)
- The container audit script checks the OSV-Scanner binary against a pinned SHA-256 digest before execution. Both Linux architecture digests matched the upstream release inventory. [OSV-Scanner release assets](https://github.com/google/osv-scanner/releases/expanded_assets/v2.7.1)
- Local checks used Windows and fixtures. This pass did not build and rescan the container images, exercise the Microsoft Store package, or validate a running reverse proxy. The earlier container advisory counts below apply to the releases identified there.

## December 2, 2026 · 0.18.2 release audit

This historical review covered the native CLI's browser interface and the Linux container's remote browser interface, including their shared Rust service, embedded frontend, ACP broker, WebSockets, and release inputs.

### Who is trusted

The native CLI listens on loopback and authenticates owner APIs. Both other local accounts and harness processes that can reach the listener need an owner credential. The CLI issues a single-use browser launch code that expires after ten minutes. The browser exchanges it for an HttpOnly, SameSite=Strict session cookie. The launch code cannot authorize bearer requests. Keep sign-in URLs private. Use `--auth-token` for clients that need an explicit bearer credential, and keep that credential out of shell history, process listings, and logs. The container authenticates remote clients and exposes the shared project volume and managed Quick Session workspaces. Its default Compose configuration publishes the host port on loopback. The operator owns HTTPS termination, proxy configuration and the choice of host mounts.

A paired device represents the workspace owner. Shells, development tools and local harness profiles run with the container runtime account. Code given an unrestricted shell can access files available to that account, including persistent application state. Use a separate deployment and runtime volume for a different trust group. Host files made available through a custom bind mount inherit the permissions of that mount. [Deployment and volume configuration](REMOTE.md)

### Findings and fixes

| Area | Finding | Release behavior |
| --- | --- | --- |
| Remote authentication | API bearer checks and browser pairing had separate failure handling. Public login challenges shared the entire pending WebAuthn pool with credential management. | Credentials use the same source cooldown. A valid browser session retains its own expiry and revocation. Public challenges are bounded per source and management has reserved capacity. Only configured proxy hops can supply the client address. |
| Passkeys and remembered devices | A long-lived login could enroll another passkey without recent verification. Management challenges were bound to the origin alone. | Enrollment uses a five-minute owner-verification window. A restored login must verify again. Management challenges bind to the originating login, exact operation and HTTPS origin. Removing a passkey continues to require a fresh proof. |
| Workspace files and ACP | Path validation and opening the file were separate operations. Previously recorded project and checkout locations needed validation against the current container mount. | HTTP file reads and brokered text reads and writes open canonical components through directory handles and reject substituted links. Docker rechecks stored roots and managed checkout locations. Native project selection and explicitly approved external ACP operations retain their existing scope. |
| Browser and preview isolation | The top-level document lacked an explicit script policy. A preview grant could outlive the browser login that issued it. | App documents use a fresh CSP nonce on every response and cannot be framed. Preview documents keep an opaque sandbox. Grants bind to the host, session, entry file and originating login. Logout or revocation rejects subsequent preview requests. |
| Service availability | Command output was collected into memory until the child exited. Each terminal connection could start another PTY. | The service drains both command streams and retains at most 256 KiB from each. It reports truncation, limits concurrent command and PTY slots, and cancels a running web command when its login expires. Brokered text I/O has an 8 MiB limit with line-range reads for larger files. |
| Local state and subprocesses | Unix file creation inherited the operator's umask. The Docker service launcher used a user-extendable executable search path. | SQLite files and saved pairing tokens are private to the owning Unix account. The container starts the image-owned service binary, creates private TLS files and makes the backend process non-dumpable. Landlock signal scoping continues to apply to workers. The embedded MCP client accepts its dedicated numeric loopback endpoint and disables redirects. |
| Dependencies and publishing | The Rust lockfile contained the bundled SQLite version affected by a WAL information-disclosure advisory. The web lockfile and desktop packaging tools also had published advisories. | The release uses the patched bundled SQLite, updates the affected npm packages, builds on Debian 13 and installs verified standalone uv binaries. Release actions use pinned revisions. Each release build records an advisory inventory from each native container image and its installed global npm packages. |

The SQLite advisory matters here because Meta-Harness uses WAL mode. The advisory applies to the bundled SQLite library. The JavaScript findings included the web archive library and desktop packaging dependencies. [RustSec SQLite advisory](https://rustsec.org/advisories/RUSTSEC-2026-0459.html) · [fflate advisory](https://github.com/advisories/GHSA-px8p-9vwx-vf98)

### Evidence and limits

- The route review followed the native bind, Host, Origin and Fetch Metadata checks, public route exceptions, pairing, WebAuthn, cookie scope, device revocation and WebSocket lifetimes. It also covered folder selection, file downloads, previews, PTY and command launch, the internal MCP listener, Git skill imports, the package allowlist and update-mode checks.
- Local deterministic tests exercise temporary workspaces, retained chat history, origin and session scope, remembered login expiry and revocation, private-file handling, bounded output and deployment-specific routes. The container release smoke tests exercise the real image under a read-only root filesystem, dropped capabilities and the Linux signal boundary.
- The application lockfiles were checked with npm audit and OSV-Scanner. The updated npm lockfiles returned zero advisories. OSV retained three Rust maintenance notices for `chrono`, `number_prefix` and `paste`. These are lifecycle risks to track. [RustSec advisory database](https://rustsec.org/advisories/)
- A scan of the published 0.17.0 AMD64 image found advisory matches in 50 Debian 12 source-package versions and two Python package versions. An inventory of its 267 installed npm package versions found matches for `glob`, `minimatch` and `tar`. The scanner also recognized Rust packages embedded in uv. These were distinct from the application lockfile findings. This prompted the move to the stable Debian release, system security upgrades at build time, a newer uv, and removal of the dedicated pip/setuptools environment used only to install uv. [Debian releases](https://www.debian.org/releases/)
- The release workflow keeps the full per-architecture image and npm reports as Actions artifacts named `image-audit-amd64` and `image-audit-arm64`. A package match requires review against the distro patch level, vendor build and code path. Opaque vendor binaries can contain dependencies that inventory tools cannot identify. [Release workflow](../.github/workflows/release-build.yml) · [OSV-Scanner](https://github.com/google/osv-scanner)
- The audit covers the application and its release artifacts. A running operator's Mac, reverse proxy, TLS settings, and private keys require separate deployment verification.

### Container findings reviewed before publication

Both native container builds passed the non-publishing release workflow. Their inventories agreed on the counts below. The reviewed candidate was `a312668`. The follow-up patch normalized the Windows test fixture’s temporary workspace in the same way as production. Publication preserves each builder’s provenance and compares the selected native manifest digests. The tagged build repeats the scans and smoke tests. [Release candidate evidence](https://github.com/pan2013e/meta-harness/actions/runs/46876635335)

| Ecosystem | Distinct package versions per architecture | Matched versions | Distinct OSV advisory IDs | IDs scored at least 9.0 |
| --- | ---: | ---: | ---: | ---: |
| Debian 13 source packages | 126 | 44 | 354 | 16 |
| Python packages and wheels | 8 | 1 | 12 | 0 |
| Rust packages recognized inside vendor binaries | 532 | 17 | 27 | 0 |
| Installed global npm packages | 267 | 3 | 22 | 0 |

The Debian matches listed no fixed version in the Debian 13 ranges at review time. Distribution-specific notes matter. Debian classifies one high-scoring glibc record as unimportant, builds Cyrus SASL with the affected mechanism disabled, and uses system certificates for its pip package. Debian still tracks an OpenSSH client finding that matters when connecting to other systems. [glibc assessment](https://security-tracker.debian.org/tracker/CVE-2019-1010022) · [Cyrus SASL assessment](https://security-tracker.debian.org/tracker/CVE-2026-129483) · [pip assessment](https://security-tracker.debian.org/tracker/CVE-2026-133949) · [OpenSSH client assessment](https://security-tracker.debian.org/tracker/CVE-2026-60002)

The service terminates TLS using Rustls. The source review did not identify an anonymous web route that runs the flagged Python TLS server code or initiates Git, SSH, curl or npm operations. Authenticated skill imports, repository operations and user-run tools can still process external data. Keep those input sources within the owner’s trust boundary and recheck the image when vendor fixes ship. [Python TLS assessment](https://security-tracker.debian.org/tracker/CVE-2026-19445)

The separate npm inventory identified `glob`, `minimatch` and `tar` in the image’s developer toolchain. The Python inventory identified the distribution’s pip wheel. The binary inventory identified upstream dependencies embedded in uv and uvx. Application dependency fixes and a zero-result npm audit of this repository do not resolve those vendor-tool advisories.
