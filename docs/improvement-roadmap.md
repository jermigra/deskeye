# DeskEye repository improvement roadmap

This is a persistent checklist of improvement opportunities from a repository-wide review. Work through it incrementally; it is a roadmap, not a commitment to a broad rewrite.

## Big picture

DeskEye already has useful boundaries between camera capture, motion estimation, transition policy, monitor coordination, OS integration, history, and the TUI. Configuration validation and atomic writes, privacy-conscious local processing, injected hardware interfaces, replay tooling, UI previews, and the pinned Nix environment are solid foundations.

The main opportunity is **reliability and reproducible validation**, followed by reducing the responsibilities concentrated in the monitor coordinator and UI. Preserve the product's focused Linux/X11 scope unless there is a concrete reason to expand it. Prefer cohesive extractions over creating a crate or framework for every subsystem.

## Priority 1 — Reliability and correctness

- [ ] **1. Complete bounded monitor and camera lifecycle operations.** Full-queue shutdown deadlocks and silent monitor termination are addressed; state snapshots coalesce, but control events are still queued without a cap. A 5-second watchdog pauses accounting on stale capture and can recover if the same read resumes. It cannot cancel or replace a permanently blocked OpenCV V4L2 open/read, so quit or camera changes may still hang. Implement a safely cancellable capture path and bound control-event storage; add regression coverage for those guarantees. (`src/monitor/worker.rs`, `src/monitor/channel.rs`, `src/camera/mod.rs`, `src/osal/camera/v4l2.rs`)
- [x] **2. Make motion evidence gap-aware.** Gaps strictly over two seconds and out-of-order timestamps reset pending transition evidence and the optical-flow baseline; the first post-reset frame only establishes a baseline. Deterministic threshold and recovery tests cover this behavior. (`src/domain/transition.rs`, `src/detection/mod.rs`, `crates/deskeye-engine/src/motion_tracking.rs`)
- [x] **3. Unify activity eligibility and recovery.** Only positively confirmed active status permits timers, history, and reminders. Unavailable activity freezes accounting at the last successful sample, clears reminders, retries with capped exponential backoff, and starts fresh timer/reminder intervals after recovery. Startup failure, mid-session failure, inactivity, and recovery are tested. (`src/monitor/activity.rs`, `src/monitor/worker.rs`)
- [x] **4. Make settings application and degraded UI states reliable.** Configuration acknowledgements are correlated to request IDs and submitted values, with edits locked while a request is pending. History distinguishes empty, unavailable, failed, and stale data while retaining last-known values after refresh failures. Subsystem warnings use typed categories and recover independently. (`src/ui/app.rs`, `src/ui/dashboard.rs`, `src/ui/history.rs`, `src/monitor/state.rs`, `src/monitor/events.rs`)

## Priority 2 — Regression coverage and automated checks

- [ ] **5. Build a reproducible detection regression suite.** Add checked-in, redistributable replay scenarios or deterministic generated sequences that run from a fresh checkout. Cover stationary scenes, raise/lower cycles, foreground motion, weak texture, lighting changes, dropped frames, and reversals; check supported processing rates and track false transitions, missed transitions, and confirmation delay. Document fixture provenance. (`tests/fixtures/`, `crates/deskeye-engine/`, `src/detection/`, `tools/deskeye-replay/`)
- [ ] **6. Add hardware-independent monitor lifecycle tests.** Cover full event queues, stalled cameras, activity and database failures, configuration changes while monitoring, recovery, and clean shutdown, using the existing injected backends. (`src/monitor/worker/tests.rs`, `src/camera/`)
- [ ] **7. Enforce a canonical project check in CI.** Run the workspace build, formatting, Clippy and Rust tests across targets, shell tests, ShellCheck, and checked-in replay scenarios. Keep local instructions and CI aligned; use Nix where practical, document the minimum Rust version, and consider dependency/security checks if they fit the maintenance workflow. (`flake.nix`, `docs/reference.md`)

## Priority 3 — Data integrity and maintainability

- [ ] **8. Make history storage robust.** Use transactions for multi-step mutations such as `trim_after()`; prevent multiple instances from closing or altering one another's sessions; validate schema versions before modifying a database; and define/test behavior for ambiguous or nonexistent local midnights. (`src/history.rs`)
- [ ] **9. Keep history queries off the monitoring hot path.** Batch daily summaries or otherwise avoid up to 365 individual queries on the monitor worker, so history browsing cannot delay camera or activity processing. (`src/monitor/worker.rs`, `src/history.rs`)
- [ ] **10. Simplify subsystem ownership without a broad rewrite.** Activity retries, capture supervision, history recording, and sitting reminders now have focused components under `monitor/`. Continue reducing coordinator policy; separate screen-specific state (especially settings draft/pending-save state) from the UI coordinator; and move shared detection/policy types behind an application-independent boundary so the live app and replay tool use the same pipeline. (`src/monitor/`, `src/ui/app.rs`, `Cargo.toml`, `crates/deskeye-engine/`, `src/detection/`, `tools/deskeye-replay/`)

## Priority 4 — Usability and project guidance

- [ ] **11. Improve camera selection and installation.** Investigate friendly camera names and stable device identifiers instead of relying only on numeric indices; consider migration behavior for existing configuration. Evaluate a tested Linux installation path so users do not need a development checkout and native build dependencies to try DeskEye. (`src/osal/camera/`, `src/config/`, `src/ui/app.rs`)
- [ ] **12. Make contributor and user guidance accurate, concise, and reproducible.** Add brief architecture/dependency-direction guidance; provide replay examples that work from a fresh checkout; correct the transition-confirmation description (continued same-direction motion can confirm, as can stability); add a privacy-safe bug-report checklist; and document public fixture provenance/licensing. Keep README concise and update it only when claims are obsolete or inaccurate. (`README.md`, `docs/`, `tests/fixtures/README.md`, `src/domain/transition.rs`)

## Guardrails

- Preserve DeskEye's focused Linux/X11 scope unless there is a concrete user need to expand it.
- Prefer incremental, testable changes over a broad architectural rewrite or a crate/framework for every subsystem.
- Do not commit personal camera recordings, generated replay reports, or fixtures that disclose personal information.
