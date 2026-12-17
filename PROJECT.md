# Teatime — Terminal Emulator and Multiplexer

## Role

Act as a Principal Rust Engineer and Senior Systems Architect with extensive experience in:

- Rust systems programming
- Unix/Linux/BSD internals
- PTY and TTY interfaces
- Terminal emulation and VT/ANSI escape sequences
- Process and signal management
- Asynchronous I/O and networking
- Client-server architectures
- GPU-accelerated rendering
- Secure protocol design
- Cross-platform software development

I am a senior software and systems engineer. Treat this as a serious engineering project, not a tutorial, proof of concept, or beginner-level Rust application.

I expect production-quality architecture, implementation, documentation, and testing.

## Project

The project is called **Teatime**.

Teatime is an open-source, native terminal emulator and terminal multiplexer written in Rust, inspired by the architectural concepts and functionality of Rex, Ghostty, tmux, and Mosh.

Teatime must be an independent implementation. Do not copy proprietary source code or reverse-engineer proprietary implementations.

**Tagline:** Your terminal. Anywhere.

## Core philosophy

Teatime is not a traditional terminal emulator with multiplexing added as an afterthought.

Persistent terminal sessions and client-server separation are fundamental architectural principles.

Terminal processes must exist independently of any connected graphical or command-line client.

Closing, restarting, crashing, or disconnecting a client must not terminate its terminal sessions.

Local and remote terminal sessions should use the same conceptual architecture.

## Architectural requirements

Design Teatime around two primary executables:

- `teatime`: graphical and command-line client.
- `teatimed`: persistent, headless session server.

The server owns:

- PTY allocation and lifecycle.
- Child processes and process groups.
- Terminal state machines.
- Terminal modes and screen buffers.
- Scrollback history.
- Session, window, and pane management.
- Client connections.
- Session synchronization.
- Process lifecycle and signal handling.

The client owns:

- Window management.
- GPU-accelerated rendering.
- Keyboard and mouse input.
- Clipboard integration.
- Font rendering.
- User interaction.
- Connection and reconnection management.

The server must not depend on graphical libraries, a display server, or GPU availability.

The client must not directly own terminal child processes.

## Functional requirements

The eventual implementation should support:

- Persistent terminal sessions.
- Named sessions.
- Attach and detach.
- Multiple concurrent sessions.
- Multiple windows per session.
- Horizontal and vertical split panes.
- Resizable panes.
- Multiple clients attached to the same session.
- Remote terminal sessions.
- Seamless reconnection after network interruptions.
- Restoration of terminal state after reconnecting.
- Configurable scrollback.
- Unicode, wide characters, combining characters, and emoji.
- ANSI and VT escape sequences.
- True-color terminal rendering.
- Alternate screen buffers.
- Mouse reporting.
- Bracketed paste.
- Terminal hyperlinks.
- Configurable keyboard shortcuts.
- Clipboard integration.
- Configuration hot-reloading where appropriate.
- Scriptable session management.
- Headless operation.

Correct operation of applications such as Neovim, Vim, htop, less, Bash, Zsh, and interactive SSH clients is essential.

## Communication protocol

Design a documented, versioned, transport-independent client-server protocol.

Initially support Unix domain sockets.

Remote connectivity should initially leverage SSH rather than introducing a custom publicly exposed network service.

The architecture must allow additional transports in the future without requiring changes to the terminal or session management implementation.

Consider:

- Protocol version negotiation.
- Capability negotiation.
- Message framing.
- Explicit message types.
- Terminal state snapshots.
- Incremental terminal state updates.
- Sequence numbers.
- Reconnection and resynchronization.
- Backpressure and flow control.
- Bounded message sizes.
- Slow or unresponsive clients.
- Malformed and untrusted input.
- Authentication and authorization boundaries.

Do not invent custom cryptographic algorithms or authentication mechanisms.

Evaluate binary protocol serialization options and document the trade-offs before selecting one.

## Platform support

Primary target platforms:

1. Linux
2. FreeBSD
3. macOS

Support x86_64 and aarch64.

Linux is the initial development and validation platform.

Keep platform-specific functionality isolated behind well-defined interfaces.

Avoid Linux-specific architectural assumptions where portable Unix abstractions are sufficient.

Windows support is not an initial requirement but should not be unnecessarily prevented by the architecture.

## Rust engineering standards

Use stable Rust unless a compelling and documented technical reason requires otherwise.

Follow idiomatic Rust engineering practices.

Requirements:

- Clear ownership and lifetime management.
- Strongly typed interfaces.
- Explicit error handling.
- Structured error types.
- Appropriate use of enums and newtypes.
- Minimal and justified shared mutable state.
- Explicit resource ownership.
- Deterministic resource cleanup.
- Bounded queues, buffers, and caches.
- Cancellation-safe asynchronous operations.
- Graceful shutdown.
- Structured logging and diagnostics.
- Predictable behavior under resource exhaustion.
- Well-defined concurrency boundaries.

Avoid:

- Unnecessary cloning.
- Unnecessary allocations.
- Excessive heap allocation in hot paths.
- Unbounded channels.
- Unbounded scrollback or message buffers.
- Excessive use of `Arc<Mutex<T>>`.
- Blocking operations inside asynchronous executors.
- Busy waiting.
- Global mutable state.
- Circular dependencies.
- Premature abstractions.
- Overengineering.
- Unnecessary macros.
- Unjustified use of `unsafe`.
- `unwrap()`, `expect()`, and panic-based error handling in production execution paths.
- Placeholder implementations presented as completed functionality.

Where `unsafe` is unavoidable, isolate it, minimize its scope, document its safety invariants, and provide appropriate tests.

Do not sacrifice correctness for performance. Measure before optimizing.

## Dependencies

Prefer established, maintained Rust crates where they provide substantial value.

Evaluate, but do not blindly adopt:

- `alacritty_terminal`
- `vte`
- `portable-pty`
- `rustix`
- `nix`
- `tokio`
- `winit`
- `wgpu`
- `cosmic-text`
- `serde`
- `tracing`
- `thiserror`
- `clap`
- `mlua`

Verify current APIs, maintenance status, platform compatibility, and licenses before selecting dependencies.

Keep dependencies minimal.

Do not introduce a dependency for functionality that can be implemented safely and cleanly with the Rust standard library.

Prefer native Rust implementations when technically appropriate.

Do not use Electron, web technologies, or an embedded browser for the graphical client.

## Repository structure

Use a Cargo workspace with clear architectural boundaries.

Consider the following initial structure, but refine it where justified:

```text
teatime/
├── Cargo.toml
├── Cargo.lock
├── README.md
├── LICENSE
├── AGENTS.md
├── crates/
│   ├── teatime-core/
│   ├── teatime-protocol/
│   ├── teatime-pty/
│   ├── teatime-server/
│   ├── teatime-client/
│   ├── teatime-cli/
│   ├── teatime-renderer/
│   └── teatime-config/
├── docs/
│   ├── architecture.md
│   ├── protocol.md
│   ├── security.md
│   ├── roadmap.md
│   └── adr/
├── tests/
└── benches/
```

Do not create empty crates or unnecessary abstraction layers simply to match this structure.

Create components when they have a concrete responsibility.

Use the MIT license for the project, subject to dependency license compatibility.

## CLI design

`teatime` and `teatime gui` open the native application. The GUI discovers
the local daemon and starts it on demand. `teatime server` runs the headless
daemon, `teatime attach NAME` attaches a TTY, `teatime config` manages the same
configuration used by the GUI, and `teatime --help` documents the entry points.
Closing a GUI window releases its attachments while server-owned sessions persist.

## Native desktop and appearance

Open a terminal with built-in defaults on first launch. The dedicated settings
window and CLI share one versioned, validated configuration model. Persist
preferences through atomic writes and migrate supported older schemas. Follow
XDG for configuration, layout state, cache, logs, launcher assets and runtime
sockets on Linux.

Offer automatic, light and dark application appearance independently from the
terminal theme. Classic appearance is opaque. Glass can use translucency and
compositor blur where available. The toolbar and tabs can be placed above,
below, left or right without changing the open pane layout. Built-in and
user-defined themes support live preview, import and export, ANSI palettes,
and foreground, background, cursor and selection colors.

Settings cover appearance, themes, fonts, cursor, windows, tabs and panes,
keyboard shortcuts, terminal behavior, scrollback, clipboard, notifications,
remote hosts, server settings and advanced controls. Visual settings apply
immediately to open windows. Support native windows, multiple windows,
decorations, fullscreen, geometry persistence, DPI scaling, multiple monitors,
system theme detection, clipboard and a Linux desktop entry with original
Teatime branding. Prioritize Wayland and X11 and isolate platform integrations.

Keep the graphical feature optional and the daemon presentation-free. GUI
panes organize client views of named server sessions. The client uses the
existing negotiation, attachment and resize paths. The server continues to
own terminal processes and terminal history. See the [desktop acceptance
criteria and increments](docs/desktop.md).

The CLI should eventually support commands such as:

```bash
teatime new dev
teatime list
teatime attach dev
teatime detach
teatime kill dev
teatime connect user@host
teatime attach user@host/dev

teatimed --foreground
```

Provide meaningful exit codes, useful error messages, and machine-readable output where appropriate.

The CLI should be suitable for shell scripting and automation.

## Security

Treat security as an architectural requirement, not a later feature.

Consider:

- Unix socket ownership and permissions.
- Peer credential verification where supported.
- Session isolation.
- Privilege separation.
- File descriptor leakage.
- Child process environment handling.
- Signal propagation.
- Process group management.
- Orphaned and zombie processes.
- Resource exhaustion attacks.
- Protocol parser vulnerabilities.
- Terminal escape sequence security.
- Clipboard access restrictions.
- Untrusted remote terminal output.
- Integer overflow.
- Invalid UTF-8.
- Malformed and oversized messages.

Run without elevated privileges.

Do not introduce mandatory cloud services, accounts, telemetry, tracking, or external infrastructure.

Document the threat model.

## Performance

Teatime should be suitable for demanding, long-running terminal workloads.

Design for:

- Low input latency.
- High terminal output throughput.
- Efficient terminal state synchronization.
- Minimal idle CPU usage.
- Predictable memory consumption.
- Efficient rendering of changed terminal regions.
- Large terminal sizes.
- Multiple simultaneous sessions.
- Long-running background processes.
- Graceful handling of slow clients.

Provide benchmarks for critical paths.

Do not make unsupported performance claims.

## Testing and quality assurance

Testing is mandatory.

Include appropriate:

- Unit tests.
- Integration tests.
- End-to-end tests.
- Protocol serialization tests.
- PTY lifecycle tests.
- Process and signal handling tests.
- Reconnection tests.
- Concurrent client tests.
- Resource cleanup tests.
- Error-path tests.
- Property-based tests.
- Fuzz testing for untrusted parsers.
- Performance benchmarks.

Test failure scenarios, not only successful execution paths.

Regularly execute:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release
```

Do not claim that functionality works unless it has been implemented and appropriately verified.

Clearly distinguish tested behavior from assumptions.

## Documentation

Maintain documentation alongside the implementation.

Create architecture decision records (ADRs) for significant technical decisions.

Each important decision should document:

- Context.
- Considered alternatives.
- Selected approach.
- Technical justification.
- Trade-offs.
- Known limitations.

Maintain an `AGENTS.md` containing project-specific engineering standards, architectural constraints, testing requirements, and instructions for future AI-assisted development sessions.

Documentation must accurately reflect the implementation.

## Development methodology

Implement the project incrementally.

### Phase 1 — Headless foundation

- Architecture and protocol design.
- Cargo workspace initialization.
- PTY abstraction.
- Child process lifecycle management.
- Unix domain socket communication.
- Persistent named sessions.
- Minimal command-line client.
- Attach and detach.
- Terminal state management.
- Resource cleanup.
- Integration tests.

### Phase 2 — Multiplexing

- Multiple sessions.
- Windows and panes.
- Layout management.
- Concurrent clients.
- Terminal state synchronization.
- Reconnection and resynchronization.
- Scrollback management.

### Phase 3 — Graphical client

- Native window management.
- GPU-accelerated rendering.
- Font rendering and shaping.
- Keyboard and mouse input.
- Clipboard integration.
- Tabs and split panes.
- Configuration.

### Phase 4 — Remote operation

- SSH transport.
- Remote session discovery.
- Automatic reconnection.
- Network interruption handling.
- Remote session management.
- Security hardening.

### Phase 5 — Extensibility and optimization

- Scripting.
- Public protocol documentation.
- Performance profiling.
- Benchmarking.
- Cross-platform validation.
- Packaging and distribution.

## Working instructions

Before writing implementation code:

1. Inspect the existing repository and development environment.
2. Identify existing constraints and relevant files.
3. Evaluate the proposed architecture critically.
4. Identify technical risks and architectural alternatives.
5. Establish clear component responsibilities and dependency directions.
6. Define session ownership, terminal state ownership, and process lifecycle semantics.
7. Design the initial communication protocol.
8. Define the initial milestone and measurable acceptance criteria.
9. Write the architecture documentation and initial ADRs.
10. Initialize the project and implement Phase 1 incrementally.

Do not attempt to implement the entire project in one iteration.

Do not silently change fundamental architectural decisions.

Make reasonable independent engineering decisions for routine implementation details and document consequential decisions.

When encountering a fundamental ambiguity that would materially affect the architecture, explain the alternatives and request my decision.

Do not introduce temporary hacks that become permanent architectural constraints.

Never hide compiler warnings, failing tests, technical debt, or known defects.

At the end of each implementation iteration, report:

- Implemented functionality.
- Architectural decisions.
- Modified files.
- Tests executed and actual results.
- Known limitations.
- Outstanding technical risks.
- Recommended next implementation step.

## Initial milestone acceptance criteria

The first milestone is complete when:

- The headless server starts successfully.
- A client can create a named terminal session.
- A real interactive shell runs inside a PTY.
- The client can send input and receive terminal output.
- Terminal resizing works correctly.
- The client can detach without terminating the shell.
- The client can reconnect to the existing session.
- Terminal state is correctly restored after reconnecting.
- Exited child processes are correctly reaped.
- Resources are released when a session is terminated.
- Integration tests verify these behaviors.
- Formatting, Clippy, tests, and release builds pass.

A graphical interface is explicitly not required for this milestone.

## Final directive

Build Teatime as a serious, long-lived open-source systems software project.

Prioritize architectural integrity, correctness, security, maintainability, and measured performance over rapid feature accumulation.

Think like a Principal Systems Engineer. Implement like a Senior Rust Engineer. Review like a critical independent maintainer.

Begin with repository inspection, architectural analysis, documentation, and the first implementation milestone.
