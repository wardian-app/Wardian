# Remote Control

Wardian Remote lets a paired phone control the Wardian desktop app over a
trusted private-network HTTPS origin. The desktop remains the host for agents,
automations, filesystem access, provider CLIs, PTYs, and telemetry.

## Requirements

- Wardian desktop running on the host computer.
- Tailscale installed and signed in on the Wardian host and the phone.
- MagicDNS and HTTPS certificates enabled for the tailnet.
- A trusted HTTPS origin such as `https://<machine>.<tailnet>.ts.net`.
- Remote access configured to bind only to the Wardian loopback gateway.

## Queue a follow-up

While the agent works, **Queue prompt** holds one message and its attachments in the open Chat. Keep Chat open for delivery when the agent goes idle. **Cancel queue** drops the pending send. Closing the agent or switching conversations cancels it too. You can keep editing while a send is pending. If the server cannot confirm attachment delivery, use **Check delivery status** before retrying.

When you switch agents, Remote keeps the unsent draft in the current tab. Return to the same agent and conversation to continue editing. Reloading the tab or starting a new Remote session clears the drafts.

**Discard closed draft** appears only when this browser recorded unsent text or files in a closed editor and the gateway confirms its protection. It releases that editor’s protection and leaves the current message and attachments alone. If an empty editor closed unexpectedly or registration was interrupted, use **+** → **Release previous editor** to clear its protection. If registration failed, the option appears beside the disabled composer.

## Attach Files from Chat

In an agent's Chat tab, the rounded message field contains **+** (**Attach file**)
on the left and a circular **Send** button on the right. Both controls stay
bottom-aligned as the message field grows with your prompt. Select **+**, then
**Files** or **Camera**.
Camera opens the phone's capture picker when supported. Each selected file
appears above the prompt inside the same field, in a compact chip with upload
progress, a thumbnail or file icon, and a remove button. Send becomes available
when every attachment is ready.
You can send attachments without entering a prompt.

![Mobile Chat composer with a ready photo attachment and a compact remove control](../assets/screenshots/remote-attachments/mobile-chat-attachment.png)

Attach up to four files, each no larger than 10 MiB and together no larger
than 25 MiB. Supported files are PNG, JPEG, WebP, GIF, BMP, PDF, UTF-8 text,
Markdown, CSV and JSON. If the phone returns HEIC instead of JPEG, export or
select a supported image format. A failed chip has explicit retry and remove
actions; uploads do not retry in the background.
If a pending attachment expires, remove its failed chip and attach the file
again. The composer preserves the prompt while you do this.

The desktop stores the files inside the selected agent's workspace and sends
their path references to the agent. The agent reads them with its ordinary
tools and permissions. Upload directories are excluded from normal Git staging.
An explicit provider read restriction still applies.
Pending uploads expire after one hour; submitted files are temporary and
remain available for seven days. Ask the agent to preserve useful material
in its normal project files before that period ends.

Removing a chip cancels its upload or discards the pending file. It cannot
retract a message already accepted for delivery. If a send loses its response,
use the composer's status recovery action before attempting another send;
an uncertain delivery must not be sent twice automatically.
If no submission is found, the composer offers an explicit retry that preserves
the same delivery ID. Recovery records last 24 hours. An expired delivery ID
cannot submit again; the preserved draft can be sent as a new user action.

Use Tailscale Serve, not Tailscale Funnel, for the v1 remote-control path.
Serve keeps Wardian private to devices in the tailnet. Funnel publishes a
service to the public internet and is outside the v1 security model.

## Set Up Tailscale

1. Install Tailscale on the computer running Wardian.
2. Install Tailscale on the phone that will become the remote control.
3. Sign both devices in to the same tailnet.
4. Confirm both devices are online in the Tailscale admin console or from the
   Wardian host:

   ```bash
   tailscale status
   ```

   PowerShell:

   ```powershell
   tailscale status
   ```

5. Open the Tailscale admin console and enable HTTPS certificates for the
   tailnet. Follow Tailscale's current guide:
   [Set up HTTPS certificates](https://tailscale.com/docs/how-to/set-up-https-certificates).

Tailscale requires MagicDNS for tailnet HTTPS names. Tailscale's HTTPS
certificate setup also notes that issued certificate names are recorded in
Certificate Transparency logs, so rename the Wardian host first if the machine
name reveals anything sensitive.

## Get the HTTPS Origin

Wardian needs the canonical HTTPS origin for the host computer, not the local
loopback URL. The origin usually has this form:

```text
https://<machine>.<tailnet>.ts.net
```

You can get the DNS name from the Tailscale admin console by opening the
Wardian host on the Machines page. You can also read it from the host CLI:

```bash
tailscale status --json | jq -r '.Self.DNSName' | sed 's/\.$//'
```

PowerShell:

```powershell
((tailscale status --json | ConvertFrom-Json).Self.DNSName).TrimEnd(".")
```

Prefix the resulting DNS name with `https://` before entering it in Wardian.
For example, if the DNS name is `desktop.tailb6e29a.ts.net`, the Wardian origin
is:

```text
https://desktop.tailb6e29a.ts.net
```

If you expose Wardian on a non-default Tailscale HTTPS port, include that port
in the origin, such as `https://desktop.tailb6e29a.ts.net:8443`. Use port 443
unless you have a specific reason to expose another HTTPS port.

## Forward Wardian Through Tailscale Serve

1. Open Wardian on the host computer.
2. Open Settings, then Remote Access.
3. Enter the Tailscale HTTPS origin.
4. Leave the local gateway host as `127.0.0.1`.
5. Use the displayed local gateway port as `<wardian-gateway-port>`.
6. Enable remote access and save the gateway settings.
7. On the Wardian host, forward the local gateway through Tailscale Serve:

   ```bash
   tailscale serve --bg --https=443 http://127.0.0.1:<wardian-gateway-port>
   ```

   PowerShell:

   ```powershell
   tailscale serve --bg --https=443 http://127.0.0.1:<wardian-gateway-port>
   ```

8. Verify the Serve configuration:

   ```bash
   tailscale serve status
   ```

   PowerShell:

   ```powershell
   tailscale serve status
   ```

9. From another device signed in to the same tailnet, open
   `https://<machine>.<tailnet>.ts.net/remote`.

If Tailscale Serve prompts you to enable HTTPS or approve Serve capabilities,
complete that browser flow and rerun the command. Tailscale Serve forwards the
HTTPS origin to Wardian's loopback gateway; Wardian itself must still bind only
to `127.0.0.1`.

To remove the forwarding rule later:

```bash
tailscale serve --https=443 off
```

PowerShell:

```powershell
tailscale serve --https=443 off
```

## Pair the Phone

1. Open Settings.
2. Open Remote Access.
3. Confirm the Tailscale HTTPS origin and local gateway port are saved.
4. Create a pairing code.
5. On the phone, open the camera or browser while Tailscale is connected.
6. Scan the pairing code or open the pairing URL.
7. Confirm that the phone opened the expected
   `https://<machine>.<tailnet>.ts.net/remote` origin.
8. Approve the pending device in Wardian on the desktop.
9. Keep Tailscale connected on the phone and use the remote app from the
   browser.

The pairing code is short-lived and single use. The phone generates its own
device key during pairing, then waits for explicit desktop approval before it
can create a remote session.

Wardian starts the local remote gateway after remote access is enabled. The
Remote Access settings panel also checks the parts Wardian can safely inspect:
whether the local gateway responds, whether the Tailscale CLI is available,
whether this desktop appears signed into Tailscale, whether Tailscale Serve
forwards the HTTPS origin to Wardian's loopback port, and whether the HTTPS
gateway responds.

Wardian does not automatically change Tailscale Serve, Funnel, certificate,
firewall, or admin-console settings. If the checklist reports a missing
forwarding rule, review the suggested command before running it.

## Pair a Separate Web Client

The Remote Access settings can also configure a paired web client. Add the exact
browser origin to the client origin allowlist before creating its pairing
offer. Use an HTTPS origin for deployed clients. HTTP is accepted only for an
explicitly configured loopback origin during local development. An empty
allowlist disables client pairing. Saving an allowlist change takes effect
immediately and keeps the gateway and its connected clients running; removing
an origin revokes that client's existing sessions.

For the Even-Wardian HUD, keep the existing Tailscale Serve forwarding rule
for the Wardian gateway. Enter the gateway origin
`https://<machine>.<tailnet>.ts.net` in the HUD's **Wardian connection** settings.
Serve the HUD itself over trusted HTTPS and open that HTTPS address on the
phone. Its browser origin must exactly match the saved allowlist entry,
including any non-default port. A non-loopback HTTP tailnet IP address cannot
pair. Check the packaged WebView's actual origin with the HUD diagnostic;
do not assume it equals the gateway origin. Browser crypto and secure key
persistence must also work on the actual phone.

For an HTTP HUD server already running on the same machine, you can add a
separate HTTPS listener without replacing the existing Wardian gateway rule.
First run `tailscale serve status` and verify that port 8443 is unused. On the
machine hosting the HUD, replace `<hud-http-port>` with its local HTTP port:

```bash
tailscale serve --bg --https=8443 'http://127.0.0.1:<hud-http-port>'
tailscale serve status
```

PowerShell:

```powershell
tailscale serve --bg --https=8443 'http://127.0.0.1:<hud-http-port>'
tailscale serve status
```

Verify that the existing HTTPS 443 rule still forwards to Wardian and the new
HTTPS 8443 rule forwards to the HUD. Open
`https://<machine>.<tailnet>.ts.net:8443/glasses.html` on the phone. The HUD's
connection diagnostic must report the expected secure origin and available
WebCrypto. Allowlist `https://<machine>.<tailnet>.ts.net:8443` as the client
origin. Keep `https://<machine>.<tailnet>.ts.net` as the gateway origin in the
HUD. Tailnet access policy must permit the selected HTTPS port.

Before pairing, install the version with paired-client support and restart the
desktop app yourself. Installing an update does not replace an already running
process. Keep the existing Tailscale Serve forwarding rule.

1. Open **Settings > Remote Access** in Wardian.
2. Add the HUD's exact HTTPS origin to **Paired-client origin allowlist**.
3. Select **Save gateway settings**. Verify that the saved origin is available
   under **Client origin**.
4. Select that origin under **Client origin**.
5. Select **Create client pairing code**. Verify that the offer shows credential
   kind `client`, the selected origin, and `agents:read` and `chat:read` grants.
6. Copy **Client pairing JSON** into the HUD's **Wardian connection** settings.
   Enter `https://<machine>.<tailnet>.ts.net` in its gateway field. The ordinary
   PWA pairing link cannot be used for the HUD.
7. Submit the offer from the HUD. Verify that a pending device appears in Wardian.
8. Check the pending device's client origin, key fingerprint, and read grants.
   If they match the HUD, select **Approve**. Approval is a separate operator action.
9. Verify that the HUD displays the agent roster and can open bounded Chat history.

Offers are short-lived and single-use. If an offer expires, create another one.
Removing its origin or revoking the device blocks later requests. As an
alternative to step 5, create the same offer from the CLI attached to the running app:

```bash
wardian remote client-pairing-offer --client-origin 'https://<hud-host>'
```

PowerShell:

```powershell
wardian remote client-pairing-offer --client-origin 'https://<hud-host>'
```

Copy the command's complete JSON output into the HUD. This command does not
change the allowlist or approve the pending device.

Omitting `requested_scopes` keeps the
existing read-only grants `agents:read` and `chat:read`. A client may request
the separate `chat:send` grant; desktop approval shows the client kind, exact
origin, key fingerprint, and requested read/send grants. A read-only device
does not gain send access when it reauthenticates. Grant send access through a
new explicit pairing and desktop approval.

The client signs a fresh challenge to obtain a 15-minute bearer token. The
token remains in client memory and is sent only in the `Authorization: Bearer`
header. A send-enabled token also receives a server-issued idempotency
namespace that remains active for 24 hours. Reauthentication reuses the active
namespace. Expiry or a Wardian restart requires a fresh signed challenge.
Client credentials do not authorize PWA endpoints, and cookies do not
authorize paired-client endpoints. A paired client can read the agent roster
and bounded Chat history; older history uses opaque cursors, and large message
bodies load on demand.

To send an ordinary message, use
`POST /remote/client/v1/agents/{session_id}/messages` with
`{ "text": "...", "input_mode": "message" }`, the bearer token, and an
`Idempotency-Key` formed from the issued namespace and one canonical UUIDv4.
Create a new key for each deliberate message. Keep the same key, target, and
exact text when recovering a lost response. Query
`GET /remote/client/v1/message-operations/by-key` with that same key to inspect
the durable operation. An `submitted_unconfirmed` operation is status-only;
do not clone it under a new key. A failed-before-submit operation also remains
the same result until the user deliberately starts another attempt.

![Remote Access setup diagnostics](../assets/screenshots/remote-control/setup-diagnostics.png)

When the origin field contains a bare hostname, Wardian saves it as HTTPS. For
example, `<machine>.<tailnet>.ts.net` becomes
`https://<machine>.<tailnet>.ts.net`. Enter the scheme explicitly only when you
need to correct or replace it. The saved origin must still be HTTPS and must
match the gateway origin used by the phone.

Only create a pairing code while the phone is on a trusted private network path
to the host. In v1, a paired phone receives full remote control for the exposed
mobile surface.

## Install the Phone PWA

After pairing succeeds, install the remote app from the phone browser so it
opens like a normal mobile app.

On iPhone or iPad:

1. Open the paired Wardian remote URL in Safari.
2. Tap Share.
3. Tap Add to Home Screen.
4. Confirm the Wardian name and tap Add.

On Android:

1. Open the paired Wardian remote URL in Chrome.
2. Open the browser menu.
3. Tap Install app or Add to Home screen.
4. Confirm the install prompt.

The PWA still reaches the Wardian desktop through Tailscale. If the phone is
offline, disconnected from Tailscale, revoked in Wardian, or outside the
tailnet access rules, the installed app cannot send commands.

### Startup behavior

The installed remote app loads the watchlist shell first. Desktop workbench
code and heavier remote surfaces such as terminal/chat, Inbox, and Settings
are loaded when their surface is opened. This keeps the initial watchlist
paint small while preserving the same remote navigation behavior.

If the first load is still slow, check the tailnet connection and gateway
response before diagnosing the browser bundle. The startup split reduces local
JavaScript transfer and evaluation work; it cannot remove DNS, TLS, Tailscale,
or remote gateway latency.

During desktop startup, provider restoration, or telemetry persistence, the
gateway can return the last complete roster immediately. If no live snapshot is
available yet, it uses the atomic saved agent configuration and marks active
entries as `Restoring`; installed provider runtimes republish their current
status after restoration, and the live status stream replaces any remaining
provisional statuses as soon as the runtime is ready. A temporary agent-state
lock does not discard statuses already observed for other agents.

The live status stream also refreshes the remote Inbox projection. If the
stream encounters a transport error, the PWA closes that connection and
reconnects with a bounded backoff. A failure while opening the initial stream
uses the same retry path. A session-expired response requires re-authentication
and does not retry until the session is restored.

The fifteen-second startup request bound applies to read-only data such as the
session and roster. Remote prompts and lifecycle, Inbox, and automation actions
can legitimately take longer while the desktop or provider completes the
operation, so the client does not abandon those mutations at the read timeout
boundary.

## Troubleshooting Setup

- **The phone cannot open `/remote`:** confirm Tailscale is connected on both
  devices, the phone can see the host in the Tailscale app, and
  `tailscale serve status` on the host shows the Wardian gateway forwarding
  rule.
- **The browser warns about the certificate:** confirm MagicDNS and HTTPS
  certificates are enabled for the tailnet, then rerun the Tailscale Serve
  command. The Wardian origin must be the full
  `https://<machine>.<tailnet>.ts.net` name, not `http://127.0.0.1`.
- **Wardian rejects the origin:** use only the scheme and host, plus an
  optional port. Do not include `/remote`, query strings, fragments, IP
  literals, or alternate hostnames in the origin field.
- **The pairing code expires:** create a fresh code from the desktop. Pairing
  offers are single use and intentionally short lived.
- **The PWA says the pairing link is expired or invalid:** create and scan a
  fresh pairing code. The old URL cannot be reused after its offer expires or
  is consumed.
- **The PWA says the device was revoked:** create and scan a fresh pairing
  code, then approve the new device on the desktop. Revocation ends the old
  device's active sessions.
- **The PWA says the session expired:** tap Re-authenticate. If that fails,
  confirm the device is still listed as paired and scan a fresh pairing code
  after revocation or remote-access reset.
- **The PWA stays on `Loading Wardian...`:** first verify that the gateway is
  reachable and that `https://<machine>.<tailnet>.ts.net/remote` serves the
  current app. After a Wardian update, fully restart the desktop so its
  embedded remote gateway serves the new build; then reload the PWA. If the
  gateway is reachable but the spinner remains, inspect the host runtime for
  provider or telemetry stalls before clearing phone site data.
- **The PWA still shows an old shell after an update:** close every open tab or
  installed-PWA window for the remote origin, then open it again after the
  desktop restart. The versioned worker removes the legacy shell cache during
  activation; do not clear site data unless the worker cannot be refreshed.
- **The installed PWA says the desktop is unreachable:** reopen Tailscale on
  the phone, confirm the desktop gateway is running, and retry. This state is
  reserved for transport or gateway failures rather than stale pairing state.
- **An agent's Chat shows an application HTTP error:** the agent detail stays
  open and earlier chat remains visible. Select **Retry Chat**. If the error
  repeats, inspect the host's chat and archive diagnostics; re-pairing does not
  resolve an error from the chat endpoint.
- **Loading older Chat reports that history could not be updated:** the desktop
  remains connected. Earlier messages and the history position stay available
  when a received page cannot be safely applied. Retry **Load older transcript**;
  re-pairing is unnecessary for a local history validation failure.
- **Chat is briefly busy while the desktop is healthy:** the selected Chat
  retries automatically, including for an Off agent. Earlier readable rows
  stay visible. A recent window can be readable while older history is still
  catching up. Scroll to request older headers; full details load when opened.
  Stable, unchanged Chat uses fewer background reads, and fresh visible
  updates bring the next read forward.
  The PWA starts with an eight-header recent target; an omitted target retains
  80. Complete groups can exceed the small target within the 80-header cap.
  This target changes neither older-history nor detail-read limits.
  A newly selected Chat can show recent text before saved history finishes
  loading. Older history and full details become available after their normal
  publication. Recent text does not enable either action early. Changing or
  clearing the conversation removes the previous recent window, including
  when the new conversation has no messages.
- **A Chat response stops before its history finishes arriving:** earlier rows
  remain visible with **Retry Chat**. An interrupted successful Chat response
  does not by itself establish that the desktop is unreachable.
- **Chat history takes longer to load:** the phone allows up to 60 seconds for
  each Chat read. A read deadline keeps Chat open with earlier rows and a
  **Retry Chat** button; it does not mean the desktop is disconnected or that
  the desktop stopped loading history. Background updates wait for the current
  read and combine pending refreshes. Switching agents or leaving Chat cancels
  the phone's pending request. Loading older history preserves its pagination
  position when newer replies refresh. If an update cannot be confirmed, the
  current rows and older position remain visible with **Retry Chat**.
- **The PWA stays on `Restoring` or Inbox does not show a desktop change:** keep
  the gateway reachable while the status stream reconnects, then reload the
  remote URL if the roster and Inbox remain unchanged. If the problem returns,
  rebuild and fully restart Wardian so its embedded gateway serves the current
  remote bundle, then verify the phone session again.

## Security Model

The Wardian desktop is the host. The phone is only a remote control surface, and
paired devices have full control of the v1 mobile surface. Treat a paired phone
like an unlocked desktop session.

Wardian rejects remote-control HTTP access, wildcard origins, non-loopback
gateway binding, reused pairing offers, reused WebSocket tickets, missing CSRF
nonces, and revoked devices.

The default remote roster does not include transcript or output text. Remote
automation runs also reject arbitrary phone-provided payloads until Wardian has
automation-specific input schemas.

Revoke a lost or untrusted phone immediately from Settings. Once the revocation
is saved, later gateway requests from that device are rejected even if another
Wardian process still has a cached session. Existing status and terminal sockets
close at their next session check. If the persistent device record is missing,
revoked, or cannot be read, the gateway fails closed.

## Mobile Surface

The v1 mobile shell opens to a monitoring-only watchlist for small screens. It
is focused on:

- Viewing active agent status in a compact list.
- Mirroring desktop watchlist and team organization.
- Collapsing noisy team sections locally on the phone.
- Opening an agent into an interactive terminal-first detail view with chat one tap away.
- Running lifecycle and prompt actions from the agent detail view.

The watchlist itself does not expose inline actions. Tap an agent row to open
the detail view before sending prompts, pausing, resuming, clearing, or killing
an agent. Use the back button or the phone/browser back gesture to return from
agent detail to the Remote tab you came from without leaving the installed PWA.

Tap **Garden** to see the paired roster as a map. Agents share districts by
team or workspace, and their colored rings show their current status. Drag to
pan, pinch to zoom, or use the zoom and fit buttons. Tap a district's count to
zoom in when its agents are too close together to tap individually. Tap an
agent to open its detail and return to the same position and zoom with Back.
The phone arranges the map from its paired roster and team membership. Manual
placements made on desktop are local to the desktop Garden.

Use the gear icon in the watchlist header to open mobile Settings. This panel
keeps phone-local preferences such as theme, the default agent detail view, and
remote terminal text size. It does not expose desktop-only runtime settings
such as shell selection, external editors, provider approval policy, or remote
access setup.

The mobile watchlist does not expose broadcast. Use agent detail for
single-agent prompts from the phone, and use the desktop app for multi-agent
broadcast automations.

When you tap an agent, Wardian opens its terminal and claims the interactive
terminal presentation automatically. You can type once control is confirmed.
Swipe or use the mouse wheel to review terminal history, including
alternate-screen terminal interfaces. Chat remains one tap away.

When Terminal first opens, the waiting notice appears over the terminal while
Wardian confirms input control. The terminal keeps its size during this wait.

If the connection drops while Terminal is open, Wardian retries the attachment
in that view. Once the view is visible and the terminal is vacant, Wardian
requests interactive control. Input is available after control is confirmed.
Commands typed while disconnected are discarded. If another view still has or
is acquiring control, the reconnected view follows its output. When another
view has control, choose **Take control** in Terminal to request it from the
same view.
HTTP(S) links in remote chat and raw remote-terminal output open through the
browser, normally in a new tab with a current-tab fallback when a popup is
blocked. Remote terminal linkification is HTTP-only; host file paths and
`file:` links stay inert because those files belong to the desktop host.

The agent detail composer sends ordinary chat messages by default. Turn on
command mode when you need to submit a provider slash command or another input
that must reach the provider command channel without chat attribution. Command
mode resets after a successful send. Ordinary prompts do not wait for the
agent's status: an offline agent starts a headless provider turn, while an
offline command remains queued until an interactive provider surface is
available.

The mobile action strip includes lifecycle controls for the selected agent.
Clone remains a desktop-only operation so the phone does not create new agent
sessions accidentally from a compact remote surface.

The mobile Inbox tab shows the same remote Inbox projection used by the desktop
queue. Durable queue and notification items are returned immediately; the
filesystem-heavy automation-run portion is reconciled in the background and
included by the next refresh. Cards start with long summaries collapsed to a
four-line preview; use Show details or Hide details to change the card state.
After a successful Inbox action, the runtime projection is invalidated so an
in-flight filesystem refresh cannot restore the resolved or dismissed card.
When an item identifies an agent session, use Open agent to move directly into
that agent's detail view. The mobile card keeps the desktop unread, status, and
timestamp cues while remaining sized for a phone screen.

![Mobile PWA Inbox showing a recent agent completion summary](../assets/screenshots/remote-control/mobile-pwa-queue-summary.png)

The mobile **Automations** tab is a read-only operational tracker. **Overview**
opens first and orders activity by urgency: items needing attention, runs in
progress, upcoming schedules, and recent outcomes. Use the large summary
shortcuts or the **Attention**, **Soon**, and **History** filters to narrow the
list. Failed outcomes are red, paused schedules are amber, and upcoming
schedules use neutral pending clock cues; paused schedules are listed separately
from **Up next**. Tap any card for exact timing, recurrence, assignment labels,
and bounded failure detail.

Wardian keeps the last successful automation snapshot visible if a refresh
fails and labels it as stale. Retry when the desktop becomes reachable. If the
tab says automation monitoring is unavailable, update the paired desktop app;
older desktop builds do not expose the bounded monitor endpoint.

The tracker does not start, stop, pause, resume, or retry automation work. Use
the desktop Automations workbench for those controls.

The service worker caches only the remote app shell and static assets. It does
not queue agent, automation, PTY, or revocation actions while offline. If the
desktop is unreachable, reconnect before sending commands.

## Boundaries

Public relay access is not part of v1. Device scopes are not part of v1. Raw PTY
streaming is not part of v1 by default; remote views use sanitized status,
terminal snapshots, or transcript summaries unless a later design explicitly
expands that surface.
