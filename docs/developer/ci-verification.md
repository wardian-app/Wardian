# Local CI verification

Run the project-owned core CI checks with:

```sh
npm run verify:ci
```

To rerun one category after a failure:

```sh
npm run verify:ci -- --only backend
```

The runner reads the marked `run:` steps from `.github/workflows/ci.yml`, so
the command list and flags stay coupled to CI. It fails fast and echoes the
literal failing command. Use `npm run verify:ci -- --list` to inspect the
resolved sequence without executing it.

`--only` accepts exactly one of `frontend`, `backend`, or `docs`. Missing,
empty, unknown, and repeated category options fail before any check starts.
Each workflow marker must immediately precede an equally indented, literal
single-line `run:` command. YAML block scalars are not supported.

Backend verification lints and tests all workspace targets, including tests
and examples. Documentation tests run separately because `--all-targets` does
not include them. `src/config/ciWorkflow.test.ts` pins the backend command list;
`src/verify-ci.test.ts` exercises invalid arguments and workflow declarations.

## Linux desktop D-Bus coverage

The Ubuntu backend coverage job runs the Linux integration test
`linux_dbus_smoke` through the workspace coverage command. The test compiles
a small GIO peer with `cc` and `pkg-config gio-unix-2.0`, then uses
`dbus-run-session` and `timeout` to run each case on a private bus. The workflow
installs the required GLib development headers and D-Bus tools.

For a focused run on a Linux machine with those tools available:

```sh
npm run rust:cache -- cargo test --locked -p Wardian --test linux_dbus_smoke -- --nocapture
```

The test covers FileManager1 reveal, early and cancelled portal responses,
and desktop notification delivery. It checks messages and the passed file
descriptor against synthetic fixtures. The coverage job still leaves real
desktop UI behavior to native qualification.

## Rust test time budget

`scripts/rust-test-time-budget.mjs` wraps the serial workspace test step. It
times each test from its result line and fails CI when a test exceeds its entry
in `scripts/rust-test-time-budget.json`: the default, or an allowlisted ceiling
for an existing slow test. Hosted runners stall, so a test over budget is
re-timed alone and keeps its faster sample; only a test over budget in both
samples fails. Ceilings only go down. A local run prints the slowest tests and
any overruns but does not fail, because timing depends on the machine; set
`WARDIAN_TEST_TIME_BUDGET=enforce` to fail locally too.

Test builds skip flush-to-disk calls routed through
`wardian_core::durability`, because a test process cannot lose power. Set
`WARDIAN_TEST_FSYNC=1` to flush anyway.

## Frontend test phases

The normal `npm run test` entry first runs the existing cache and turn-ended
Node contracts, the bounded-runner contracts, and the app-free Chat Saved-fixture
and harness-observer contracts, including preview timing fixture and ruler
checks that require no native app. It then runs the complete
`scripts/compiler-input-guard.test.mjs` suite in a dedicated Node child before
starting Vitest and its jsdom workers. The child retains its existing Node
executable, unfiltered arguments, cwd, inherited environment, UTF-8 capture,
and 30-second deadline. The fixture matrix calls the same verification
dispatcher as the CLI with an explicit cwd and environment. It intercepts
child launch at that boundary. The npm, Windows environment, and nested
dead-code cases still exercise their process boundaries.

The runner emits the full captured stdout and stderr, including partial output
on a timeout, followed by structured spawn context. An execution error, signal,
missing status, or nonzero status fails `npm run test` before Vitest and later
verification commands. The other verification argument and workflow contracts
remain in Vitest. No separate manual guard command is required.

Earlier timeouts remain historical failures. Moving the required suite out of
the DOM worker pool does not identify their original active case or cause.

## Archive adoption throughput

The `adoption-throughput` feature enables a manual synthetic release test.
It creates an isolated Wardian home and a 25,574,400-byte Codex selection with
3,072 numbered user messages. It does not launch a provider or use a live import.
The deterministic scheduling and body-budget regressions remain in default CI.

From the repository root, run:

```sh
node scripts/rust-build-cache.mjs cargo test -p Wardian --release --lib --features adoption-throughput adoption_throughput_synthetic_fixed_range -- --nocapture --test-threads=1
```

PowerShell:

```powershell
node scripts/rust-build-cache.mjs cargo test -p Wardian --release --lib --features adoption-throughput adoption_throughput_synthetic_fixed_range -- --nocapture --test-threads=1
```

Require exit status 0 and a `SYNTHETIC_ADOPTION_RESULT` with `status: "complete"`,
`archive_read_ready: true`, and `detail_complete: true`. The test checks every
canonical body, the pinned end and append exclusions, the unchanged native
receipt, and an ordinary Chat detail response. `WORKER_DONE` alone is insufficient.
The reported time covers the admitted worker through quiescence; fixture setup,
correctness assertions, and cleanup are outside that interval.

Set `WARDIAN_ADOPTION_PROFILE=1` in the test process's environment to emit step,
gap, and phase diagnostics. Keep instrumented runs separate from uninstrumented
throughput comparisons. Record the source revision, build, and host load with
each comparison; message size and provenance affect the work per byte.

## Protected compiler inputs

Schedulers can supply `WARDIAN_PROTECTED_INPUT_MANIFESTS` as a JSON array of
absolute manifest paths. Each manifest is either an array of records with an
absolute `path`, or an object containing that array in `files`. Length and hash
fields remain the scheduler's integrity contract. The admission guard uses
only the explicit path inventory; it does not discover protected artifacts.

Normal `verify:ci` execution checks admission immediately before spawning a
Cargo step. It rejects any protected path within
the compiler target or intermediate build tree. Existing ancestors resolve
through filesystem symlinks and Windows junctions; missing suffixes are
appended without creating directories. Windows comparisons ignore case and
containment uses path segments. A target containing ordinary reusable output
is allowed when it is disjoint, or when no inventory is supplied.

The shared entry `scripts/compiler-input-guard.mjs` also admits a wrapper's
actual executable, argument vector, environment and working directory. It
prints a JSON admission result and exits nonzero on rejection. It never starts
Cargo. With the carrier set, a POSIX wrapper can call:

```sh
node scripts/compiler-input-guard.mjs --cwd '<absolute-workspace-path>' --program cargo -- check --workspace
```

PowerShell, with the wrapper's selected `$program` and `$arguments`:

```powershell
$guardArguments = @('--cwd', $sourceRoot, '--program', $program, '--') + $arguments
& node (Join-Path $sourceRoot 'scripts/compiler-input-guard.mjs') @guardArguments
if ($LASTEXITCODE -ne 0) { throw 'Compiler protected-input admission rejected.' }
```

The carrier must be set before admission and inherited by `verify:ci` children.
The scheduler owns inventory completeness and must keep the admitted argv,
environment, cwd, paths and links stable until compiler launch. This is a
prelaunch path check, not a sandbox for build scripts or arbitrary file writes.

Root derivation supports literal Cargo target arguments, target/build environment
settings, hierarchical Cargo config and simple `--config` path settings, using
[Cargo's path bases](https://doc.rust-lang.org/cargo/reference/config.html#config-relative-paths).
A workspace-root default is supported. Unknown placement fails before spawn:
this includes ambiguous paths, config includes or unsupported TOML, compiler
wrappers/extra flags, build-directory templates, conflicting special target
environment overrides and member/package defaults without an explicit target.
Without an inventory, existing execution behavior is unchanged. The focused
Node suite in `scripts/compiler-input-guard.test.mjs` is also run by
`src/verify-ci.test.ts` during frontend unit verification.

For `npm run check:rust-deadcode`, the guard derives the metadata target from
the original cwd/environment/config without invoking metadata. The subsequent
check explicitly passes `--target-dir <metadata-target-dir>`;
`<metadata-target-dir>/rust-deadcode/<hash>` is its copied source cwd. Thus the
metadata target tree covers both compiler output and the source copy. The same
guard checks the actual metadata exec, admits the returned target before
source-copy writes, and checks the actual Cargo check argv/environment/config
from its copied cwd immediately before dispatch. Unknown placement fails closed
at each boundary. Ordinary known disjoint metadata targets are admitted, and
no-inventory behavior is unchanged.

## Dead-code gates

Two [knip](https://knip.dev) passes over `src/` run in the frontend job:

- `npm run check:deadcode` treats tests, E2E specs, and scripts as entry
  points. It catches files and exports that nothing reaches, including unused
  test helpers.
- `npm run check:deadcode:production` runs `knip --production`, which drops
  every test entry. Only `src/main.tsx`, reached through `index.html`, remains.
  It catches production code that only its own tests import.

When the production pass reports an export, delete it and the tests that only
exercise it. If it is deliberate test support, such as a test seam, a fixture
builder, or an invariant checker, keep it and add an `@internal` JSDoc tag with
the reason:

```ts
/** @internal Test support, no production caller: resets module state between tests. */
export function resetForTesting() {}
```

knip ignores `@internal` exports only in production mode. The default pass
still reports one that tests stop using.

A file that only tests import is excluded from the production project in
`knip.json` with a `"!<path>!"` pattern. The trailing `!` limits the exclusion
to production mode. `src/test/**` is excluded as a directory. Every other
exclusion names one file. `src/config/vite*.ts` is excluded because only
`vite.config.ts` imports it, and knip does not trace plugin config files in
production mode.

For provider fixtures, shared environment locks, and deliberate contention,
use [Test Reliability](./test-reliability.md). That guide maps each pattern to
its executable check and states the limits of the evidence.

The local sequence covers the frontend, backend, and documentation quality
steps. PR screenshot/code-claim checks, dependency audits, coverage uploads,
and browser/native suites remain CI- or environment-specific.

## Dependency audits

CI runs `cargo audit` with only the two documented RustSec ignores in the
workflow, plus `npm audit --audit-level=high`. The Windows updater dependency
uses an immutable official plugins-workspace revision because the latest
published updater still selects vulnerable `zip` 4; this revision selects
`zip` 9 and requires Tauri 2.12. Replace the Git pin with a registry release
when a published updater selects `zip` 9 or newer and its Tauri requirement is
met by Wardian's pin. The updater's default archive feature remains enabled.
Keep the npm API on Tauri's matching minor and the updater npm binding at the
same exact version as its Rust crate so the native CLI mismatch guard passes.

The hosted `Backend (macOS - Codex Home ACL)` job runs the focused Codex home
platform tests on `macos-latest`. Its native fixtures check that a private
directory without an extended ACL is accepted and one with an ACL entry is
rejected. This is filesystem validation, not a Codex spawn or provider test;
that runtime acceptance still requires a separate Mac run.

A local pass does not complete PR delivery. Follow [Pull Request
Delivery](./pull-requests.md) to monitor hosted checks on the latest published
commit, resolve failures, and verify that all applicable checks have finished
successfully before declaring the task complete.

CI validates pull requests against any base branch, including stacked PRs.
The `Wardian Docs` workflow also accepts any PR base when its existing docs,
package metadata, or workflow path filters match. Pull requests build docs;
Pages configuration, artifact upload, and deployment remain disabled for PRs.
Both workflows retain `main`-only push triggers, and the docs workflow retains
its manual `workflow_dispatch` trigger. Routing and Pages guards are pinned in
`src/config/ciWorkflow.test.ts`.

## Rust dead code

`npm run check:rust-deadcode` fails when Rust production code contains an item
that no production code uses. It is the Rust counterpart of
`check:deadcode` (knip). It runs in the Windows backend job and in
`verify:ci -- --only backend`. Tests never count as callers: an item that only
tests call is dead in production. `telemetry::maintain` (#1082) had tests and
no production caller.

The script runs three checks:

| Check | Scope | Method |
| --- | --- | --- |
| rustc | The `src-tauri` library | The script copies the workspace under `<cargo-target-dir>/rust-deadcode/`. In the copy, every `pub` item in `src-tauri/src` becomes `pub(crate)`, except the functions that `main.rs` calls (`run`). Then it runs `cargo check --workspace --lib` without `cfg(test)`. Each `dead_code` warning that rustc then reports is a finding. |
| Token search | Shared library crates (`wardian-core`) | An item is dead when production code cannot reach it by name. Production code in another workspace crate, and crate code outside any item (for example a trait impl), are the roots. A name used inside an item counts only once that item is reachable, so a chain or cycle of items that only call each other is dead. Definitions, `impl` headers, `use` declarations, comments, `#[cfg(test)]` code, tests, and examples do not count. |
| Commands | `tauri::generate_handler!` | Every registered command must be invoked by name from non-test frontend code or Rust production code. Frontend names are string literals found with the TypeScript parser, so a name in a comment never counts. A `debug_*` command can also be invoked from `e2e/`, `e2e-native/`, or `scripts/`. |

The script never writes to the checkout. It updates the copy in place and
rewrites only files whose content changed, so cargo reuses its incremental
state. When nothing changed, a run takes a few seconds. After a change to
`src-tauri` or `wardian-core`, the script checks the copy's crates again.

**Platform.** CI runs the check on Windows, and the baseline is recorded on
Windows. rustc cannot see a caller that the current platform compiles out,
such as `#[cfg(unix)]` code on Windows. If compiled-out code names a reported
item, the check sets that item aside. For a method, field, or variant, the
compiled-out code must also name the item's type. `--verbose` lists the items
set aside. A baseline entry whose item this platform compiles out is never
reported as stale. On Linux or macOS, the check can report `#[cfg(unix)]`
items that the Windows CI run does not see.

### When the check fails

The output names each item and the exact baseline entry it would need. Do one
of the following:

1. Delete the item. This is the expected fix for code that nothing calls.
2. Call the item from production code, if a call is missing. A cleanup or
   retention function with no caller is often a missing call.
3. Keep a test-only helper next to the tests that use it. Put it inside the
   test module (`#[cfg(test)] mod tests { ... }`), or in a test-support module
   declared once as `#[cfg(test)] mod test_support;`. Do not add
   `#[cfg(test)]` to the function itself. `check:budgets` counts a
   `#[cfg(test)]` attribute directly on a `fn` in production files as a
   test seam, and fails when that count rises.
4. Add the entry to `scripts/rust-deadcode-baseline.json`. Use this option
   only when the item must stay and none of the options above applies, for
   example a field that holds a resource until `Drop`. Add the entry to the
   group whose reason matches, or add a new group with a one-line reason. The
   reviewer must accept the reason.

`#[allow(dead_code)]` also silences rustc. Prefer the baseline, because the
baseline keeps each kept item and its reason in one reviewed file.

### Shrinking the baseline

When you delete or start calling a baselined item, the check fails until you
remove its entry. Remove the entry by hand, or run:

```sh
npm run check:rust-deadcode -- --prune
```

`--prune` removes only entries that match no finding on this platform. It
never adds entries.
