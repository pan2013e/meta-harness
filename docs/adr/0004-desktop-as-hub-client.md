# Treat the desktop app as a Hub client

Status: accepted on 2026-12-28, not yet implemented

A **Hub** is a Meta-Harness backend. It owns the chats, routing, approvals and database. Today the Electron app always starts its own Hub and shows only that one, so a person with a remote Docker Hub has to leave the desktop app and use a browser. The desktop app will become a client that connects to a Hub, as a browser does. It can still start a local Hub on the same computer, and that remains the default for a new installation.

The desktop app opens the Hub's own address and runs the web app that the Hub serves. A remote Hub needs a valid HTTPS address. The local Hub keeps using HTTP on loopback, as today. The interface and API therefore always come from the same version, and the current same-origin checks, cookies and WebSocket authentication stay unchanged.

A local Hub keeps its loopback listener, private launch token and owned process lifetime. It is not reachable from other devices. Using several devices requires the container deployment, which already has the HTTPS, authentication and worker isolation that remote access needs. The rule that native listeners accept local clients only does not change.

## The desktop bridge depends on the Hub

The preload script currently exposes one set of functions, and the main process accepts calls from whatever origin the local backend reported. Widening that check to remote addresses would hand every function to a remote Hub. A remote Hub therefore gets its own, smaller preload. For every call, the main process also checks the window, the main frame, the exact Hub origin, the app page and whether that Hub may use the function.

| Capability | Local Hub | Remote Hub |
| --- | --- | --- |
| Title bar, badge, tray activity, spell check | Yes | Yes |
| Notifications and clipboard copy | Yes | Yes |
| Read the clipboard | Yes, after a user gesture | No. Paste uses the browser's paste event or the native Edit menu. |
| Native folder picker | Yes | No. The path would belong to the wrong computer, so the Hub's folder picker is used. |
| Reconnect with the launch token, backend proxy settings | Yes | No |
| Install a desktop update | Yes | No. The app offers it from its own menu. |

- Windows keep the current renderer sandbox and context isolation, with Node integration off.
- Each remote Hub gets its own Electron storage partition. Cookies, cache and permissions are not shared between Hubs. Web permissions are denied by default, for both requests and checks.
- Remote addresses must use HTTPS with a valid certificate. There is no option to ignore certificate errors.
- The Hub list and connection screen are bundled with the app and use a separate preload. Hub pages cannot read or edit the list.
- A link outside the selected origin opens in the system browser only after the user clicks it. Redirects and scripts cannot open one.
- Notifications, tray actions and menu commands remember which Hub they came from, including after the user switches Hubs.
- Quitting stops a local Hub that the app started. It never stops a remote Hub.

## Considered Options

- **Bundle the web app in Electron and call the Hub across origins.** Rejected. It would need CORS, a second login method and support for every combination of desktop and Hub versions.
- **Let the desktop app's local Hub listen on the network.** Rejected for now. Native Hubs have no worker isolation, so an exposed one would put the owner's whole account behind a single login. It can be reconsidered separately if running a container proves to be a real obstacle.
- **Drop the local Hub from the desktop app.** Rejected. A single-computer setup should keep working without Docker.

## Consequences

- The desktop app needs a Hub switcher, a connection screen, and offline and certificate error states.
- The interface must stop using the presence of the desktop bridge to mean "the Hub is local". Those checks move to the Hub's reported deployment and the individual capabilities.
- Signing in with a passkey inside Electron must be tested on each platform. Where it does not work, the pairing token can sign in to a Hub that still allows it. A Hub in passkey-only mode ([ADR 0005](0005-distributed-agent-nodes.md#protecting-the-hub)) then needs a browser at the same address, so passkey support in Electron must be settled before desktop users are asked to enroll nodes.
- `AGENTS.md` keeps the loopback rule for native listeners. Its description of Electron, the specification's deployment table and the feature availability page change when this ships.
- This decision can ship before nodes. Passkey sign-in must be tested in the packaged macOS and Windows builds, not only in development.
