# Single owner for graphical desktop launches

Every graphical launch used to load the same `desktop.json`. This opened
duplicate views of the same PTYs and let both clients save to the same file.
Multiple attachments remain supported by the daemon and through the session
picker.

The client uses a layout file per local server socket in its XDG state
directory. A process acquires the layout file's advisory lock before restoring
and holds it until GUI shutdown. The lock also serializes binding the
layout-specific endpoint under the existing private client IPC directory. A
concurrent launcher waits for the endpoint or acquires the lock if the owner
exits during startup. After connecting it sends the existing
`client.window.new` action once. The existing peer UID check, frame limits
and bounded UI queue apply. Settings-only launches do not acquire a desktop
lock. The daemon protocol and session ownership are unchanged.

The running desktop keeps the local socket selected at launch, so its
attachments and saved session references stay scoped to the same server. The
first eligible startup for the configured default server moves the legacy
layout to that server's file. Existing layout contents and version migration
are preserved.

Client discovery alone would allow simultaneous launches to both become
owners before either was visible. A daemon-based launcher would require the
headless server to track desktop state. A client-side lock and explicit
endpoint coordinate startup without either dependency.

Forwarding requires the same desktop state and runtime directories. A busy
client can fail to acknowledge a launch within the CLI timeout, including
while first-run onboarding is open. An acknowledged action creates the
window and starts the normal asynchronous shell connection.
