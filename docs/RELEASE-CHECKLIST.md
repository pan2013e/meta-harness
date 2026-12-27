# Release checklist

Use this checklist to record manual release coverage for the cumulative candidate. Repeat affected checks if the code or packaging changes. Use a disposable project with a known base commit, a tracked text file, and an ignored build directory. Back up any existing app data before testing upgrades.

Record the commit, version, date, tester, OS and architecture, driver and CLI versions, and evidence for each result. Mark each item passed, failed, blocked, or waived by the owner. Keep pairing links, credentials, private paths, and conversation contents out of shared notes.

For 1.0.0 the owner waived the manual soak and authorized publication after automated verification and release review, including the [documented third-party advisory matches](SECURITY-AUDIT.md#container-dependency-inventory). The [candidate CI run](https://github.com/pan2013e/meta-harness/actions/runs/47385838804) and [packaging rehearsal](https://github.com/pan2013e/meta-harness/actions/runs/47385850766) record automated coverage. This checklist makes no claim of manual verification for unchecked items. Virtual worktrees and SSH workspaces retain their Beta labels.

The owner authorized publication of 1.1.1 on December 5, 2026. The [candidate CI run](https://github.com/pan2013e/meta-harness/actions/runs/47488643368) passed on Windows, macOS, and Linux, including real Linux FUSE and loopback OpenSSH. Manual live-account checks, clean-machine package installations, and a deployment soak remain unverified for this candidate.

The owner authorized merging PR #28 and publishing v1.3.0 on December 7, 2026. Candidate verification covers the Windows, macOS, and Linux CI matrix, including FUSE, loopback OpenSSH, browser profiles, and Docker PTY access. The native Electron smoke passed on hosted macOS and a standard-user Windows desktop. Live provider sign-ins, clean-machine package upgrades, and a deployment soak remain unverified. Virtual worktrees and SSH workspaces remain Beta. [Candidate verification](https://github.com/pan2013e/meta-harness/pull/28#issuecomment-7476843193)

The owner authorized merging PR #32 and publishing v1.4.0 on December 7, 2026. Candidate CI records the automated checks, including a registry fixture that verifies unchanged Docker layers by digest. Live provider sign-ins, clean-machine upgrades, and a deployment soak remain unverified for this release. [Candidate verification](https://github.com/pan2013e/meta-harness/pull/32/checks)

The owner authorized merging PR #33 and publishing v1.5.0 on December 8, 2026, subject to passing verification. Candidate checks cover the read-only command allowlist and workspace file operations. Live provider timing and clean-machine upgrades remain unverified. [Candidate checks](https://github.com/pan2013e/meta-harness/pull/33/checks)

## Version 2.19.1

The [offline gallery](https://github.com/pan2013e/meta-harness/blob/v2.19.1/docs/media/screenshots/v2.19.1/README.md) covers the workspace, drawer, Settings, bottom sheet, and connection status in the iPhone WebKit profile with simulated insets. Pixel assertions check all four themes, and the workspace and Settings checks cover the opaque surfaces used for native tint sampling.

- [ ] After upgrading and re-adding the Home Screen icon, verify the native status-bar tint, clock contrast, and header clarity on a physical iPhone in Obsidian and Daylight. Check the resting workspace, open drawer, Settings, and a bottom sheet. Close and reopen the app if the native tint retains the previous theme.

## Version 2.19.0

The release includes the eleven reviewed UI fixes and an [offline gallery](https://github.com/pan2013e/meta-harness/blob/v2.19.0/docs/media/screenshots/v2.19.0/README.md) for all four themes. Local executor verification, the Rust workspace suite, and the Chromium and iPhone WebKit cases passed. The final Inbox and base-update revisions also passed focused tests on both engines. A physical iPhone check found that the sidebar and backdrop still left gaps at the top and bottom, addressed in 2.19.1.

- [ ] Verify live account sign-in and run a clean-machine package upgrade and a deployment soak.

## Version 2.18.7

The owner requested publication on December 12, 2026. [PR #99](https://github.com/pan2013e/meta-harness/pull/99) was merged as `80da528` with the same application tree as the candidate that passed [Ubuntu, Windows, and macOS CI](https://github.com/pan2013e/meta-harness/actions/runs/49075335769). The Linux executor verification and offline desktop and mobile gallery passed. [Packaging rehearsal](https://github.com/pan2013e/meta-harness/actions/runs/49078523490) · [Offline gallery](https://github.com/pan2013e/meta-harness/blob/v2.18.7/docs/media/screenshots/v2.18.7/README.md)

- [ ] Run background commands in signed-in Claude Code and Antigravity. Check when the ACP prompt returns relative to command and subagent completion. A harness that reports no background activity has up to two seconds after its reply to send the first qualifying update.
- [ ] Receive a notification on a locked iPhone and tap it to open the chat.
- [ ] Inspect the top blur in the installed iOS Home Screen app.
- [ ] Verify that a paused task resumes when live provider quota returns.

Clean-machine installations and a deployment soak remain unverified. Windows Store certification is tracked separately.

## Version 2.7.0

The owner requested publication on December 12, 2026. The [offline gallery](https://github.com/pan2013e/meta-harness/blob/v2.7.0/docs/media/screenshots/v2.7.0/README.md) covers desktop and mobile workflows in four themes. The [Docker development rehearsal](https://github.com/pan2013e/meta-harness/actions/runs/48977743320) exercised the executor changes in fresh Linux AMD64 and ARM64 containers. Windows x64 verification uses Node 24.18.0, Cargo 1.100.0, Git 2.55.0.windows.3 and sccache 0.20.1.

The automated checks use synthetic provider data. Physical phone rotation and keyboards, live provider sign-in and profile migration, clean-machine installs and a deployment soak remain unverified. Docker users who previously chose a custom or default CLI profile may need to sign in again. Store certification is tracked separately.

## Version 2.6.1

The owner authorized a second release on December 12, 2026 after verification. [PR #89](https://github.com/pan2013e/meta-harness/pull/89) adds offline coverage for Claude profile rotation, shared usage requests and backoff. The [screenshots](https://github.com/pan2013e/meta-harness/blob/v2.6.1/docs/media/screenshots/v2.6.1/README.md) show an example usage pause without a real account. The Windows x64 verification environment matches 2.6.0. Live overnight renewal, device installs and a deployment soak remain unverified.

## Version 2.6.0

The owner authorized tagging and publication on December 12, 2026 after verification. The [staged package run](https://github.com/pan2013e/meta-harness/actions/runs/48949039032) uses application revision `e3df9a2`. The [screenshot archive](https://github.com/pan2013e/meta-harness/blob/v2.6.0/docs/media/screenshots/v2.6.0/README.md) uses offline fixtures. Local checks use Windows x64, Node 24.18.0, Cargo 1.100.0, Git 2.55.0.windows.3 and sccache 0.20.1. Browser coverage includes Chromium, Firefox, WebKit, Pixel 7 and iPhone 15 profiles. The executor fixture probe also ran under Linux in WSL.

Physical mobile keyboards, provider sign-in and upgrades against live subscriptions, a live agent PR push, clean-machine installation and a deployment soak remain unverified. The browser tests cover focus and one activation per tap with a draft in the editor. The phone profiles do not open real software keyboards. Virtual worktrees and SSH remain Beta.

## Candidate and CI

- [ ] When running a soak, record the full Git revision and the start and end dates. Exercise ordinary projects over repeated sessions, restarts, and upgrades.
- [ ] Verify the version in **About** or the authenticated health response. Match the displayed short commit, when available, to the full build revision. For container builds, use the image revision label or the source checkout used for the build. Check that revision on Windows, macOS, and Linux CI.
- [ ] Confirm the version check, web typecheck, tests, production build, Rust formatting, Clippy with warnings denied, and workspace tests passed in that order.
- [ ] Inspect the Ubuntu job. Both required driver flags must be enabled. Confirm an actual FUSE mount and a real loopback OpenSSH round trip ran, including host-key rejection, a large binary, promotion, and teardown.

Build test packages from that revision. The **Release build** workflow with **Publish** unchecked saves the Mac disk image and container audit reports as workflow artifacts. It does not push the test images to GHCR. Build the images locally for the Docker checks and record the resolved harness versions. Follow the [Windows packaging instructions](SPECIFICATION.md#74-build-and-versioning) for the AppX.

## Live harnesses

Use owner-approved accounts and a small task budget. Repeat all three steps for each harness. Keep these live checks outside CI.

| Harness | Sign-in | Turn and follow-up | Quota probe |
| --- | --- | --- | --- |
| Codex | ☐ | ☐ | ☐ |
| Claude Code | ☐ | ☐ | ☐ |
| Antigravity | ☐ | ☐ | ☐ |

1. In **Settings → Harnesses & Models**, confirm the intended CLI and profile are detected. Complete sign-in through the provider and refresh the probe.
2. Ask the member to describe the fixture, then request a small edit. Confirm the reply, activity steps, and diff. Reopen the session and confirm the follow-up retains context.
3. Refresh quota. Compare the provider's available windows and reset times with the UI. Record unavailable windows explicitly. Confirm two personas using one adapter share its quota.

## Session and recovery

- [ ] Connect a test GitHub account, cancel a second sign-in, select an authorized private repository, and check ordinary URL cloning. In a disposable OS profile, confirm HTTPS helper setup and a permitted Git operation.
- [ ] Start with an empty profile. Check that the setup card explains missing Git and harnesses, opens the right settings, and refreshes after sign-in. Try project and Quick Session creation.
- [ ] Upgrade a disposable older database with committed changes still in the WAL. Verify the backup opens independently, retains those changes, and survives cache cleanup. Restart without another migration and check that no duplicate backup appears.
- [ ] Export diagnostics. Inspect the JSON for useful status and absence of private text, paths, hostnames, and credentials. Use only synthetic markers when testing redaction.
- [ ] Run two executors and a read-only review. Confirm clean edits integrate, the reviewer cannot change protected paths, and the primary checkout stays unchanged until promotion. Exercise a conflict, a failing post-merge check, **Fix**, and promotion.
- [ ] Stop a turn during a consultation. Restart the backend and explicitly resume. Check the recovered work, pending dispatch decisions, and absence of duplicate integration.
- [ ] Expand two long turns, load older steps, disconnect and reconnect, then compare the visible history with a full export. Confirm collapsed cards still show activity.
- [ ] Leave a shell open in another browser. Archive, restore, and finally delete the disposable session. Verify shell exit, checkout cleanup, and preservation of the primary project. Exercise off-branch recovery separately and follow the reported recovery instructions.

## Platform checks

### Windows x64

- [ ] Build the AppX using the registered identity. Verify the package version, publisher, architecture, and capabilities against Partner Center. Test launch and upgrade using a signed test distribution or Store flight. Record which artifact was installed.
- [ ] With WinFsp installed, create a virtual session, edit a tracked file, run Git status in Web Shell, and promote. Archive and reopen the checkout. Confirm mount cleanup on exit. Test native block cloning on ReFS where available and ordinary checkout fallback on NTFS.

### Apple Silicon

- [ ] Download the unsigned ARM64 candidate DMG from the trusted build. Verify its digest, install into Applications, and exercise the documented [Gatekeeper flow](https://support.apple.com/en-us/102445) on a clean account. Confirm launch, quit, and relaunch.
- [ ] With FUSE-T installed, repeat the virtual checkout, shell, promotion, archive, and unmount checks. Verify timestamps with an incremental build. Confirm native worktrees work without the optional driver.

### Linux Docker

- [ ] Test the candidate container on AMD64 and ARM64. Follow the [deployment guide](REMOTE.md) with the local candidate image selected. Record the image ID or digest and verify the version after a restart with persistent storage.
- [ ] Inspect both packaged development runs. Confirm GitHub CLI, Cargo, rustfmt, Clippy, and all workspace checks ran as the ordinary image user. Try the container agent GitHub switch with a disposable account and verify the setting after a restart.
- [ ] Pair over HTTPS, enroll a passkey, sign out, and sign back in with it. Revoke a second login and confirm its shell and preview access end.
- [ ] Verify Landlock ABI 6 or newer. In the disposable project, confirm a worker can commit privately, a successful turn integrates, and stopping a turn leaves the public branch unchanged. Confirm the server can still stop worker processes.
- [ ] Start a demo on an enabled loopback port and open it from chat. Stop it, reopen the tab, restart it, and retry. Verify a disabled port remains unavailable.

### Beta workspaces

- [ ] On each supported backend OS, try virtual worktrees and an SSH repository on a real test host. Use a Linux host with working FUSE for the Linux check. The default Compose deployment omits the FUSE device. Record the backend and remote host OS, filesystem, and OpenSSH version.
- [ ] Verify a changed host key is refused. Exercise large binary and new-file sync, a shell open during another command, review, promotion, and cleanup. Confirm harness sign-in stays on the backend.
- [ ] Record soak duration, failures, recovery steps, and any lost or duplicated work. Keep each feature marked **Beta** unless its own cross-platform evidence supports graduation.

## Owner sign-off and publication

- [ ] Resolve failures and document any blocked coverage before deciding whether to release. Check the user guide, API compatibility notes, installation instructions, and upgrade notes against the tested candidate.
- [ ] Only after owner sign-off, prepare the final version and move all **Unreleased** notes into its changelog section. Repeat verification, compare the final package and harness versions with the tested builds, and follow [publishing a release](SPECIFICATION.md#publishing-a-release).
- [ ] After publication, verify the public DMG digest, both GHCR architectures and revision labels, and Store certification status. Once Microsoft publishes, verify the signed Windows package is attached to the matching GitHub release.
