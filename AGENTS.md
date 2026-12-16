# AGENTS.md

## Scope of work

- Implement only what the user requests. Do not introduce unrelated fixes, refactors, features or UI changes.
- Prefer the simplest correct implementation. Avoid speculative abstractions, unnecessary indirection, premature optimization and future-proofing.
- Preserve existing behavior, defaults, interfaces and UI conventions unless changing them is necessary for the request.
- Follow nearby implementation patterns. Reuse existing code and components where appropriate instead of introducing parallel implementations.
- Report unrelated issues separately instead of fixing them.
- Investigation, review and planning requests do not authorize implementation.

## Before editing

- Check `git status --short` and inspect relevant diffs. Preserve unrelated changes, including untracked files. Do not revert or overwrite changes you did not make.
- Trace the behavior or failure to the code that owns it before making changes. Fix the root cause and add a focused regression test when practical.
- Do not conceal failures with silent fallbacks, swallowed errors, disabled validation or unnecessary compatibility paths.
- Verify dependency APIs against the versions used by the workspace. Consult local dependency sources when necessary.
- Add or upgrade dependencies only when necessary for the requested change.
- Keep comments focused on non-obvious constraints and decisions. Do not restate what the code already expresses.

## Where to make changes

- **Pages and navigation** — In `viabox-app/src/pages/`, keep each page type in its own module. Declare routes in `mod.rs`, navigate through the global `Router` and render the active branch with `outlet()`. Read dynamic IDs from the route, as in `nodes.rs`.
- **GPUI state** — Keep transient controls on the page. Observe only the entities the view reads and retain the subscriptions. Use `state::change` or `state::try_change` for profile edits so saving and rollback follow the existing path.
- **UI components** — Reuse `viabox-app/src/ui/` and gpui-kit controls. Follow existing toast patterns for user-facing action feedback and use skeletons while statistics load. Add or update user-facing strings in both `viabox-app/locales/en.yml` and `zh-CN.yml`.
- **Background work** — Send commands through `viabox-app/src/backend/` and return results through events or replies. Keep I/O and blocking operations out of render methods. Schedule refreshes in `scheduler.rs` and implement update logic in `viabox-core/src/runtime/`.
- **Domain logic** — Keep profiles, strategy groups, routing and config generation in `viabox-core`. Change parsers in `viabox-subscription`, traffic storage and aggregation in `viabox-stats`, and process management and native API calls in `viabox-sing-box`. Keep GPUI dependencies in `viabox-app`.

## Invariants

- Preserve node IDs across subscription refreshes. Test that strategy groups and routing rules still reference the correct nodes after reordering or removal.
- Preserve JSON merge semantics: objects merge recursively, extension arrays precede generated entries and empty arrays preserve existing entries. Cover changes to these semantics with tests.
- Append new preset batches to `RULE_SET_MIGRATIONS` and update both platform rule-set scripts. Test fresh installs, upgrades, name conflicts and deleted presets. Never restore a deleted entry on upgrade.
- Keep managed rule files in `rule-sets/` under the user data directory. Use bundled files only for initialization and migration.
- ViaBox downloads rules with the default HTTP client and records successful update times. Pass only local rule files to sing-box. Respect each subscription’s own download preference.
- Validate data before replacing files. Keep profile and desktop preference writes atomic.
- Preserve platform-specific behavior. Do not assume Windows and Linux have equivalent native APIs or system behavior.

## Runtime safety

- Never use the user's running sing-box, system proxy, TUN interfaces, autostart settings or real profiles for tests.
- Do not modify actual operating system settings or interfere with running engine processes during verification without explicit permission.
- Keep real subscription URLs, credentials and profile data out of fixtures, logs and generated artifacts.
- Set `VIABOX_DATA_DIR` for isolated app runs. An isolated data directory does not isolate operating system state.
- The desktop app uses only the sing-box executable beside it. Ignored engine tests use `VIABOX_TEST_SING_BOX`.

## Verification

Run commands from the workspace root. Start with focused tests for the affected crates. For Rust changes, run the following workspace checks before handing off:

```sh
cargo fmt --all --check
cargo check --workspace --all-features --locked
cargo test --workspace --locked
```

- Use `--offline` for checks and tests when dependencies are cached.
- Use local fixtures and loopback servers. Keep live engine and rule-set downloads out of ordinary builds and tests.
- Reuse the configured Cargo cache and wait for build locks. Never create temporary Cargo target or build directories, override `CARGO_TARGET_DIR` or `CARGO_BUILD_BUILD_DIR`, or pass `--target-dir`.
- Do not weaken tests, suppress diagnostics or disable validation merely to make checks pass.
- Do not fix unrelated pre-existing failures as part of verification.
- Run `cargo clean` or generate local installers only when explicitly requested.

## Git commits

- Keep commits atomic. Each commit should cover one logical change and its related tests or documentation. Split independent changes into separate commits.
- Write commit subjects in the form `type: message`, for example `fix: authenticate package downloads`.

## Packaging and releases

- Keep Windows packaging in PowerShell and Linux packaging in Bash.
- Fetch current rule sets and the latest stable sing-box during packaging. Verify the engine digest and retain licenses, source information and checksums.
- Preserve existing rule files on upgrade. Keep Windows app-data deletion opt-in.
- Keep the README, changelog and release notes in English. Follow the `## vX.Y.Z` heading and flat bullet list in `CHANGELOG.md`.
- Trigger release builds only on version tags. Limit write access to the draft release job.
- Push commits or tags, change remotes or publish releases only on explicit request.

## Handoff

- Review the final diff for unintended changes before handing off.
- Summarize the actual changes and explain non-obvious implementation decisions concisely.
- Report verification results, pre-existing failures and relevant platform or runtime checks that could not be performed.
- Do not claim that a change works beyond what was verified.
