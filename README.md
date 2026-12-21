# ohpm-rs

A Rust reimplementation of the **ohpm** (OpenHarmony package manager)
command-line tool.

The headline feature: **`ohpm-rs publish` authenticates entirely from environment
variables — no TUI prompts.** This makes CI/CD publishing unattended, which the
original Node implementation cannot do (it prompts for the private-key
passphrase interactively).

## Installation

Install a prebuilt binary with [cargo-binstall](https://github.com/cargo-bins/cargo-binstall):

```sh
cargo binstall ohpm-cli
ohpm-rs --version
```

The crate is named `ohpm-cli`; the installed command is `ohpm-rs`. Releases
published with the binary workflow provide x86_64 and ARM64 builds for Linux
(glibc 2.35+), macOS, and Windows. Archives and `SHA256SUMS` are attached to the
[`ohpm-cli` GitHub Releases](https://github.com/harmony-contrib/ohpm-rs/releases).
Older releases and other targets may fall back to building from source. To
require a binary from this repository, use
`cargo binstall ohpm-cli --strategies crate-meta-data`.

To build from source explicitly:

```sh
cargo install ohpm-cli --locked
```

## Commands

```
ohpm-rs (OpenHarmony package manager), a Rust reimplementation of ohpm

Commands:
  install     Install package(s) from the registry or local sources
  update      Update package(s) within their declared version ranges
  uninstall   Uninstall package(s)
  clean       Remove installed modules and lockfiles
  publish     Publish a package to the registry
  prepublish  Pre-verify package content without publishing
  init        Create an oh-package.json5 file or a HarmonyOS project
  config      Manage the ohpm configuration file
  login       Log in with a private key and store the access token
  unpublish   Unpublish a package from the registry
  info        Display information about a package
  list        Display the dependency graph (basic)
  audit       Check locked dependencies against a local advisory file
  ping        Test network connectivity to the registry
  root        Print the effective oh_modules folder
  run         Run a script defined in oh-package.json5
  version     Bump the package version
  cache       Manage the ohpm cache folder
  build       Build an OHOS native module (cargo-ohrs build)
  artifact    Generate an ohpm .har file from build artifacts
  cargo       Run a cargo command inside the OHOS environment
  doctor      Verify the native development environment
```

## Reproducible installs

Run `ohpm-rs install --frozen-lockfile` in CI after committing the v3
lockfile. It requires the configured per-module or unified project lock.
A missing, incomplete or changed resolution fails before lifecycle hooks,
downloads and store writes. Matching installs may download pinned artifacts.
The package manager leaves the manifest and lockfile untouched.

Use `install --lockfile-only` separately to regenerate a lock for review.
Frozen installs reject package arguments and `--lockfile-only`. Workspace
selections check all selected members before installing any of them.

Rust callers can set `InstallOptions { frozen_lockfile: true, ..Default::default() }`
or call `ohpm_core::install::check_frozen_lockfile` for validation alone.
A v3 lock records a shared specifier map. Changes that leave all resolved
entries identical, such as moving a declaration between groups, cannot be
distinguished from that map alone.

### Observing and cancelling dependency operations

In `ohpm_core::install`, use a fresh `InstallControl` per operation. The
original free functions and `InstallOptions` are unchanged.

```rust,ignore
let control = InstallControl::default().with_listener(move |event| {
    let _ = ui_events.send(event);
});
let cancel = control.clone(); // Give this handle to the cancel button.
let outcome = control.install(&client, &config, prefix, &args, &options).await;
```

The same arguments work for `control.update` and `control.uninstall`.
Listeners run synchronously and serially. Forward events to the UI without
blocking. Stages reflect work actually performed. Fetching and verification
can interleave for concurrent packages and cache hits. Only linking has
a known module count. Lockfile-only mode skips store placement and linking.
Events contain no package names, URLs, credentials or error messages.

Call `cancel.cancel()` and keep awaiting the result. Cancellation interrupts
network and lock waits and stops new work. Running hooks, Git operations
and filesystem placements finish at safe boundaries. The last cancellation
point is the start of `Persisting`. Once metadata writes begin, the operation
continues to completion or failure. Cancellation returns `InstallCancelled`.
Each operation emits one `Finished` event with its status and a summary of
hooks, cache, store, links and metadata. Completed effects are retained.
A cancelled operation can be retried with a new control.

## Creating packages and projects (`init`)

`ohpm-rs init` writes an `oh-package.json5` by default and can scaffold a
standard stage-model project in the layout DevEco Studio creates:

| `--type`            | Creates                                                                                         |
| ------------------- | ----------------------------------------------------------------------------------------------- |
| `package` (default) | `oh-package.json5` only (the reference `ohpm init` behavior)                                    |
| `project`           | Application project: root `AppScope`/`hvigor` files plus the `entry` HAP module (Empty Ability) |
| `har`               | Static library project: an HAR module plus the project root                                     |
| `hsp`               | Shared library project: an HSP module plus the project root                                     |
| `native`            | Rust N-API module project (cargo-ohrs init); `--package` also creates a HAR wrapper             |

Running `ohpm-rs init` in a terminal without `--type` opens a small TUI that
asks for the template, name, scope/bundle name, SDK version, and output
directory. Scripts and `-y` never prompt: with no `--type` they get the legacy
`oh-package.json5`.

```sh
# oh-package.json5 in the current directory
ohpm-rs init -y

# Scoped package manifest
ohpm-rs init -y -g example

# Application project with an entry module
ohpm-rs init -y --type project --api-version 20 MyApp

# Static / shared library project
ohpm-rs init -y --type har @example/my-lib
ohpm-rs init -y --type hsp @example/shared-lib --path ./packages/shared

# Rust N-API module with an ohpm package wrapper (native; non-interactive)
ohpm-rs init --type native --package @example/native-demo native-demo
```

Flags:

- `name` — package/module/project name; defaults to the current directory.
- `-g/--group <scope>` — wraps the name as `@scope/name` (package, har, hsp).
- `--bundle-name <bundle>` — application bundle name (defaults to
  `com.example.<name>`); accepted for har/hsp as well.
- `--api-version <version>` — `5.0.0(12)` (default), `20`, `26.0.0`, or any
  `x.y.z(N)` SDK string. It drives `targetSdkVersion`/`compatibleSdkVersion`,
  `modelVersion`, the `@ohos/hypium` version, and API-specific template paths.
- `-p/--path <dir>` — output directory (created if missing); defaults to the
  current directory.
- `-f/--force` — overwrite files from an earlier scaffold. Without it, any
  existing generated file aborts before anything is written.
- `--package <name>` — ohpm package name for `--type native`; when set, the
  generated Rust project also gets a `package/` HAR wrapper. `native` is
  non-interactive and is not offered by the TUI.

The `har`/`hsp` project root contains a single module named after the unscoped
package (`my-lib` → `my_lib`) and is wired into the root `build-profile.json5`.
The `project` type creates the `entry` module. All templates use the stage
model and ArkTS, with generated placeholder icons, so `ohpm-rs install` and a
DevEco/hvigor build can run directly in the new directory.

## Auditing locked dependencies

`ohpm-rs audit --advisories ./advisories.json --prefix ./entry` prints a
JSON report. Omit `--prefix` to use the nearest package. For a unified
lockfile, supply the project root. The command reads the v3 lock and
manifests without fetching packages, running hooks or changing the store.

Supply a local version 1 JSON file from a source you trust. Each entry
pairs a package name with a Node semver range and an advisory ID. Use a
single range with `||` for multiple intervals of the same advisory.

```json
{
  "version": 1,
  "advisories": [
    {"id": "EXAMPLE-1", "package": "@example/lib", "range": ">=1.0.0 <1.2.3"}
  ]
}
```

`source` identifies the supplied file. Each finding gives the package,
locked version, advisory ID, module and a shortest path of lockfile keys
from each affected direct dependency. Coverage depends on the contents
and freshness of the supplied file. There is no default online feed.

| JSON status | Meaning |
| --- | --- |
| `not_configured` | No advisory path supplied |
| `unavailable` | File unreadable, malformed or unsupported |
| `no_data` | Empty file or empty advisory list |
| `invalid_graph` | Manifest or lock missing, inconsistent or unsupported |
| `no_match` | No advisory in this feed matched the locked versions |
| `findings` | One or more matches |

Only `no_match` exits successfully. Incomplete reports include a `detail`
message. Rust callers can use
`ohpm_core::audit::AuditReport::read(prefix, Some(advisory_path))`
and match the typed `status` without invoking the CLI.

## Running scripts

`ohpm-rs run <alias> [-- <args...>]` executes an entry from the `scripts`
section of `oh-package.json5`, using the nearest package directory as its
working directory. Use `--prefix <directory>` to select a package explicitly.

```json5
{
  scripts: {
    build: "node build.js --mode debug",
    release: "ohpm run build -- --mode release",
  },
}
```

```sh
ohpm-rs run build
ohpm-rs run build -- --mode release --verbose
ohpm-rs run release --prefix ./entry
```

Behavior follows the ohpm script compiler (checked against 26.0.0.630):

- Parameters after `--` append or replace matching `-key`/`--key` parameters,
  including `--key=value` forms; they apply to the last command in an alias.
- Nested `ohpm run` aliases are expanded internally, without requiring ohpm on
  `PATH`. Alias references and cycles are checked before execution. Other ohpm
  commands in scripts are rejected.
- Aliases start with a lowercase letter, contain only letters, digits, `:`,
  `_`, or `-`, and are at most 128 characters long. Passed parameters are
  limited to 2048 UTF-16 code units including spaces.
- `&&` and `||` outside quotes separate commands. As in ohpm, the first
  short circuit ends the current alias, including any later operators.
  Nested `ohpm run` with ` -- ` cannot be combined with logical operators.
- Scripts use `$SHELL` (or `sh`) on Unix and `%ComSpec%` (or `cmd`) on Windows,
  inheriting the environment and standard streams. A failed script makes the
  CLI exit with status 1. `--log_level` and `--debug` are also supported.

As an extension, missing script aliases suggest up to three similar names
(for example, `biuld` suggests `build`). Suggestions never run automatically;
errors from an existing script retain their original failure details.

Workspace mode uses the existing `ohpm-workspace.yaml` membership and filters:

```sh
ohpm-rs run build --workspace
ohpm-rs run build --filter @example/app,@example/library -- --mode release
ohpm-rs run build --workspace --prefix /path/to/workspace
```

`--filter` also enables workspace mode. Members run sequentially in directory
order, including packages with `publish: false`; excluded packages are omitted.
Members without the requested script are skipped, and the command fails if no
selected member defines it. All selected scripts are checked before execution;
the first runtime failure stops the remaining packages. The workspace root
does not need an `oh-package.json5` and runs only if listed as a member.
Typo suggestions in workspace mode use only the selected members' scripts.

## Native builds (`ohrs` compatibility)

The `cargo-ohrs` CLI from the `ohos-rs` project is available as native
`ohpm-rs` subcommands:

| Command            | Purpose                                                                 |
| ------------------ | ----------------------------------------------------------------------- |
| `init --type native` | Scaffold a Rust N-API module (`--package` also creates the HAR wrapper) |
| `build`            | Cross-compile a Rust crate to `.so` and generate `index.d.ts`           |
| `artifact`         | Package build products into an ohpm `.har`                              |
| `cargo`            | Run an arbitrary cargo command with the OHOS environment                |
| `doctor`           | Check SDK discovery, Rust version, and installed rustup targets         |

SDK discovery accepts the layouts produced by
[`openharmony-rs/setup-ohos-sdk`](https://github.com/openharmony-rs/setup-ohos-sdk)
and DevEco Studio:

1. `--sdk-native <dir>` on `build`/`cargo` (explicit override)
2. `OHOS_SDK_NATIVE` — the `native` directory exported by `setup-ohos-sdk`
3. `OHOS_NDK_HOME` — an SDK root containing `native` (DevEco default)
4. `OHOS_BASE_SDK_HOME` / `DEVECO_SDK_HOME` — scanned for `native` and API-version subdirectories
5. `HOS_NDK_HOME` — HarmonyOS SDK root

HarmonyOS (`hms`) headers and libraries are picked from the `hms` sibling of the
OpenHarmony SDK, or from `HOS_NDK_HOME` when set. Without an HMS SDK the build
uses the OpenHarmony toolchain, as `cargo-ohrs` did.

```sh
# Rust N-API module with an ohpm package wrapper
ohpm-rs init --type native --package @demo/native native-demo

# Cross-compile and package
ohpm-rs build --arch arm64 --release
ohpm-rs artifact --name native

# Arbitrary cargo command in the OHOS environment (use `--` before cargo args)
ohpm-rs cargo -- build --release

ohpm-rs doctor
```

The CLI itself uses `bpaf` and `owo-colors` (migrated from `clap`), matching
the `ohrs` implementation.

## Searching a module's registry

Create one `ohpm_core::registry::RegistrySearch::from_config(&config)?`
per selected module. Call `session.search("@corp/ui", 1, 20).await?`
with a keyword, scope or scoped name and positive page and size values.
The first registry for the matching scope takes precedence over the
module's first default registry. The official registry uses the public
OHPM index. Other registries use `api/packages/search` under their base
URL. Each page reports the actual endpoint, packages and an optional
total. When neither pages nor total is available, a full page suggests
another page may exist.

The session reuses proxy and CA settings. Only an exact private registry
match can send its configured `:_read_auth` value. Search disables redirects
and ignores global environment tokens and publish credentials. Treat
`SearchAuthError` as a prompt to check the registry's read credentials.
On module changes call `session.cancel()`, create a new session and discard
pages whose `session_id` differs from the new `session.id()`. Cancellation
returns `SearchCancelled`. Drop a single search future to stop just that
request.

## Architecture

A cargo workspace with three crates:

- **`crates/ohpm-core`** — library: configuration (`.ohpmrc` + env overrides),
  package manifest/archive handling, integrity hashing (sha1 + sha512 in ssri
  format), the registry client, RSA-signature login, the publish orchestrator,
  and the install pipeline. Fully unit- and integration-tested against a mock
  registry.
- **`crates/ohpm-core/src/install/`** — the install subsystem (mirrors
  `lib/core/install/`, architected like pnpm's Rust engine): dependency
  resolution (`spec`/`semver`/`packument`/`resolver`), the
  `oh-package-lock.json5` lockfile (`lockfile`), the dependency graph
  (`graph`/`node`), the content-addressed store + extraction (`store`), the
  `oh_modules` symlink phase (`symlink`), the `oh_modules/.ohpm/lock.json5`
  install record (`lock_record`) and the pipeline orchestration (`root`/
  `mod`). The lockfile, install record, `oh_modules` layout and manifest
  rewrites are byte-compatible with the reference (verified against ohpm 6.0.1
  on the public registry). `install`, `update` and `uninstall` share the same
  pipeline (`run_pipeline`), like the reference's `installModules`; `update`
  clears/deletes the matching lockfile specifiers before re-resolving, and
  `uninstall` drops the packages from the root requirements and rewrites the
  manifest.

Version conflicts are resolved to the max-satisfying version by default
(`resolveVersionConflict2LockFile` + the flattened graph view), the lockfile
specifiers/packages are rewritten accordingly, and the strict strategy
(`resolve_conflict_strict`) is implemented including the strict alarms; the
local dependency-name inconsistency alarm (enforced by
`enforce_dependency_key` / the build-profile `useNormalizedOHMUrl` config) and
the registry name case-consistency alarm mirror `lib/core/alarm/`. The
`overrides` / `overrideDependencyMap` / `exclusions` fields of
`oh-package.json5` are applied during the graph build (mask + exclusion, the
`maskedByOverrideDependencyMap` tag written to the lockfile and the install
record), parameterized installs (`@param:` markers via `--parameter-file` or
the manifest `parameterFile` field) substitute the project manifest, and
target installs (`--target_path` + `dependencyMap.json5`) switch the module
roots, the lockfile name (`oh-package-<target>-lock.json5`) and write the
resolved module manifests into `<target>/resolve-conflict/<module>`.

Protocol extensions beyond the reference (which rejects them), mirroring
pnpm/pacquet:

- **git specs** (`install/git.rs`): `git+https://...`, scp-style and
  `https://...git` URLs with `#commit|branch|tag|semver:<range>|path:<dir>`
  fragments; the commit is pinned in the lockfile and re-installs work with
  the fixture repo deleted. Pure-Rust via the gix crate (no system git).
- **`ohpm:` aliases**: `"foo": "ohpm:bar@^1.0.0"` installs bar under the
  alias key foo; the specifier keeps the alias, the packages key and the
  store dir use the real name.
- **`workspace:` protocol**: `workspace:*|^|~|<range>|./path|<member>@*`
  resolves against `ohpm-workspace.yaml` members as links; the publish flow
  rewrites them to versions (`^`/`~` prefixes kept, alias form becomes
  `ohpm:<member>@<version>`).
- **`crates/ohpm-native`** — native build support ported from `cargo-ohrs`:
  SDK discovery (including the `setup-ohos-sdk` `native` layout), the
  cross-compilation environment, N-API `.so` builds, `index.d.ts` generation,
  `.har` packaging, native project scaffolding, and `doctor`.
- **`crates/ohpm-cli`** — the `ohpm-rs` binary: `bpaf` command definitions and
  thin command handlers.

Reference layout: the ohpm source in `lib/` of the DevEco Studio 6.1.1.280
installation (`config/`, `core/registry/`, `core/publish/`, `core/package/`).

## Build & test

```sh
cargo build --workspace        # binary: target/debug/ohpm-rs
cargo test  --workspace        # unit, mock-registry, and real-CLI tests
```

### Host platforms

The source build supports Linux, Windows, and macOS. Package directory links use
relative symlinks on Unix and NTFS junctions on Windows; junctions do not require
administrator privileges or Developer Mode. File links in archives and Git
dependencies are restored after their targets, with a hard-link fallback on
Windows when symbolic-link privileges are unavailable.

GitHub Actions runs the complete workspace test suite and a release CLI build on
Ubuntu, Windows, and macOS. CLI integration tests execute real installs, reinstalls,
workspace retargeting, cleanup, local HAR installs, packing, prepublish checks, and
unified version changes under paths containing spaces and Unicode. Registry tests
use local mock servers and need no publishing credentials.

## Releasing the Rust crates

The [Release-plz workflow](.github/workflows/release.yml) follows
[openharmony-ability](https://github.com/harmony-contrib/openharmony-ability/blob/main/.github/workflows/release.yml)
and runs on pushes to `main`. It can also be run manually on `main`.

1. After a Release PR is merged, `release-plz release` publishes `ohpm-core`
   and then `ohpm-cli` to crates.io, and creates a tag and GitHub Release for
   each crate (`ohpm-core-v<version>` and `ohpm-cli-v<version>`).
   When `ohpm-cli` is released, the same workflow builds all six platform/CPU
   combinations from that tag, smoke-tests the packaged executables, and uploads
   the archives and checksums to its GitHub Release. It then verifies
   `cargo binstall` against the published crate and Linux binary, with source
   compilation and third-party binary sources disabled.
2. Once that job succeeds, `release-plz release-pr` creates or updates the next
   Release PR with version, internal dependency, lockfile, and changelog changes.
3. Review the Release PR and merge it after Platform CI passes to publish the
   next version. Keep its `release-plz-` branch prefix so release-plz can
   recognize it.

[release-plz.toml](release-plz.toml) sets `release_always = false`, so ordinary
commits prepare a Release PR without publishing. Both crates keep the shared
`workspace.package.version`; their changelogs live in
[`ohpm-core/CHANGELOG.md`](crates/ohpm-core/CHANGELOG.md) and
[`ohpm-cli/CHANGELOG.md`](crates/ohpm-cli/CHANGELOG.md). The CLI changelog also
includes core changes. Commit messages such as `feat:`, `fix:`, and `changed:`
populate the Added, Fixed, and Changed sections; other commits go under Other.

Configure these repository Actions secrets before publishing:

- `CARGO_REGISTRY_TOKEN`: a crates.io token with permission to publish both
  `ohpm-core` and `ohpm-cli`.
- `RELEASE_TOKEN` (recommended): a GitHub token with Contents and Pull requests
  read/write access to this repository. The workflow falls back to
  `GITHUB_TOKEN` when it is absent. PRs created with `GITHUB_TOKEN` do not
  automatically trigger Platform CI; use `RELEASE_TOKEN` for that automation
  (see the [release-plz token guide](https://release-plz.dev/docs/github/token)).

When using the `GITHUB_TOKEN` fallback, enable **Settings → Actions → General →
Workflow permissions → Allow GitHub Actions to create and approve pull requests**.
If publishing fails, rerun the failed workflow after fixing the cause; release-plz
skips crate versions that are already published. For a manual retry, select `main`
while its latest commit is still the merged Release PR.
If only a binary job fails, use **Re-run failed jobs** to retain the original
release output and retry the binary build/upload.

## Environment-variable authentication (CI)

All auth inputs are read from `OHPM_*` environment variables, which override
`.ohpmrc` files. **Precedence: CLI flags > env vars > `.ohpmrc` > defaults.**

| Variable            | Purpose                                                                                                 |
| ------------------- | ------------------------------------------------------------------------------------------------------- |
| `OHPM_ACCESS_TOKEN` | Read-write access token — used directly, skips login. Highest priority.                                 |
| `OHPM_PUBLISH_ID`   | Publish id for the SSH-key login flow.                                                                  |
| `OHPM_KEY_PATH`     | Path to the encrypted private key for the login flow.                                                   |
| `OHPM_KEY_CONTENT`  | The private key PEM **content** directly — no file needed (CI secrets). Alternative to `OHPM_KEY_PATH`. |

Key formats: PKCS#8 encrypted (`BEGIN ENCRYPTED PRIVATE KEY`), unencrypted
PKCS#8/PKCS#1, and **traditional OpenSSL encrypted PKCS#1** (`BEGIN RSA
PRIVATE KEY` with `Proc-Type: 4,ENCRYPTED` / `DEK-Info:` — AES-128/192/256-CBC,
DES-EDE3-CBC, DES-CBC), all decrypted in pure Rust.
| `OHPM_KEY_PASSPHRASE` | Private-key passphrase. **No interactive prompt is ever shown.** |
| `OHPM_READ_ACCESS_TOKEN` | Read-only token (used by `info` / `ping`). |
| `OHPM_REGISTRY` | Default registry override. |
| `OHPM_PUBLISH_REGISTRY` | Publish registry override. |
| `OHPM_STRICT_SSL`, `OHPM_CA_FILES`, `OHPM_HTTP(S)_PROXY`, `OHPM_NO_PROXY`, `OHPM_LOG_LEVEL`, `OHPM_FETCH_TIMEOUT` | Network / logging overrides. |

The SSH-login values can also be passed as CLI flags: `publish`, `login` and
`unpublish` accept `--publish_id`, `--key_path` (or `--key_content` for the
PEM text itself), and `--passphrase` (prefer the `OHPM_*` env vars in CI —
command-line arguments are visible in the process list).

### Auth resolution for `publish` (write)

1. `OHPM_ACCESS_TOKEN`
2. `{registry}:_auth` stored in `.ohpmrc` (e.g. `"//repo.harmonyos.com/ohpm/:_auth"`)
3. SSH-key login: `OHPM_PUBLISH_ID` + `OHPM_KEY_PATH` + `OHPM_KEY_PASSPHRASE`
   → RSA-PSS signature over `v1-{publishId}-{timestamp}-{nonce}`
   → `POST {registry}login_pss` → access token. Falls back to the default
   `login` endpoint on HTTP 400/404, exactly like the reference.

If a value (or the passphrase) is missing, publish **fails fast with a clear
error** instead of prompting — the key behavioral difference from the original
ohpm.

## Publishing in CI

```sh
# Fast path: you already have a token. Publish from source by default —
# no argument packs the current package directory automatically.
export OHPM_ACCESS_TOKEN="<token>"
ohpm-rs publish --publish_registry https://repo.example.com/ohpm/

# Tokenless path: private-key login, fully from env.
export OHPM_PUBLISH_ID="<publish-id>"
export OHPM_KEY_PATH="/path/to/key.pem"       # or OHPM_KEY_CONTENT="<pem>"
export OHPM_KEY_PASSPHRASE="<passphrase>"
ohpm-rs publish

# Pre-built packages: pass the har/tgz explicitly (or a source directory).
ohpm-rs publish my-lib.har
ohpm-rs publish ./src/mylib

# Obtain and persist a token once (stored in ~/.ohpm/.ohpmrc).
ohpm-rs login --publish_id <id> --key_path /path/to/key.pem
```

`publish` (and `prepublish`) input resolution: no argument = current package
directory, packed on the fly; a directory argument = pack that directory; a
`.har`/`.tgz` argument = publish the pre-built package as-is. In a workspace,
`--workspace` publishes every publishable member (or `--filter <pkgs>` a
selected subset); `publish: false` members are skipped. Before each real
upload, `publish` queries the target publish registry for the exact
`name@version`. An already-published version is skipped with a warning, while
other versions of the same package continue normally. Registry/auth/protocol
errors fail the command instead of being treated as an unpublished version.

`publish --dry-run` validates everything locally — packing, metadata, and the
auth configuration (the key is parsed, the token/env/config inputs are
checked) — but makes **no network requests** and uploads nothing:

```sh
ohpm-rs publish --dry-run            # [DRY RUN] +name version (size, files, auth)
ohpm-rs publish --workspace --dry-run
```

## Building HAR packages

`ohpm-rs pack` builds a `<name>-<version>.har` from a source directory
(npm-pack style):

```sh
# Pack the current package directory (nearest oh-package.json5).
ohpm-rs pack

# Pack a specific module; --output controls the destination dir.
ohpm-rs pack native_ability --output dist/

# Source directory → har → publish in one step.
ohpm-rs publish native_ability --publish_registry https://repo.example.com/ohpm/
```

Packaging rules (hvigor conventions):

- gzip tar with a `package/` prefix; entries sorted for deterministic output.
- Always excluded: `oh_modules`, `node_modules`, `.hvigor`, `.git`, `.idea`,
  `.ohpm`, `.tmp`, `.cxx`, `build`, `target`, `.DS_Store`, nested `*.har`,
  `oh-package-lock.json5`.
- A gitignore-style [`.ohpmignore`](https://developer.huawei.com/consumer/cn/forum/topic/0201145899734297171)
  at the module root filters out additional files (`#` comments, `!` negation,
  `* ? **` globs; a pattern without `/` also matches the file name at any
  depth).
- `publish`/`prepublish` accept a directory input and pack it first.

### Review an archive before writing it

`ohpm_core::pack::PackOptions` lets an IDE request a read-only plan.
The existing `pack(source, output)` and the default options retain the
original selection rules. Set exclusions explicitly for a reviewed export.

```rust
use ohpm_core::pack::{LinkPolicy, PackOptions};

let mut options = PackOptions::default();
options.link_policy = LinkPolicy::WithinModule;
options.exclude_local_config = true;
options.exclude_credentials = true;
options.exclude_output_dir = true;
let plan = options.preview(source, output)?;
for entry in plan.entries() {
    println!("{entry}");
}
for (path, reason) in plan.excluded() {
    println!("{path} {reason:?}");
}
// After confirmation, write to plan.har_path().
let outcome = plan.write()?;
```

The plan lists sorted `package/…` paths and one reason per excluded file
or subtree. Local settings include registry RC files, `local.properties`
and `.env` files. Credential filters cover registry RC files, common SSH
and netrc names, key files and keystores. These are filename filters.
Review the list for project-specific secrets and use `.ohpmignore` for
other names. A distinct output subtree can be excluded even if populated.

Preview creates no directory or HAR. Writing rechecks the selection,
ignore rules, manifest and file contents. On `PackPlanStale`, request a
new preview. Both reviewed and immediate writes replace the destination
only after the compressed archive is complete. For an immediate export
with exclusions, call `options.pack(source, output)`.

### Selecting a link policy

Set `options.link_policy` before preview or immediate export. The canonical
directory selected as `source` defines the module boundary. The policy also
covers the manifest, `.ohpmignore` and Windows directory junctions.

- `LinkPolicy::Follow` preserves the default. It can archive files from
  outside the module and skips broken links and cycles.
- `LinkPolicy::Reject` fails on encountered links.
- `LinkPolicy::WithinModule` follows links to files or directories whose
  resolved targets are inside the module. It rejects broken links, cycles
  and targets outside the module.

A `PackLinkError` identifies the module-relative path and reason. If a link
becomes invalid after preview, `plan.write()` returns `PackPlanStale` with
the reason and leaves any previous archive in place. Keep the source tree
stable during a write. Validation runs before archiving.

## Workspace mode

A monorepo is identified by an **`ohpm-workspace.yaml`** at the workspace root
(schema modeled on `pnpm-workspace.yaml`):

```yaml
packages:
  - "packages/*"
  - "modules/**"
exclude: # optional: drop members by path glob or package name
  - "packages/internal"
  - "@scope/private"
version: # optional versioning policy
  mode: unified # unified | independent (default independent)
```

When publishing a package that lives inside a workspace, `file:` protocol
dependencies are **resolved and rewritten to the target package's version**
before the metadata is uploaded, so published manifests never reference local
paths:

```json5
// source oh-package.json5
{
  name: "@app/app",
  version: "0.9.0",
  dependencies: { "@demo/lib": "file:../lib" },
}
```

```json
// uploaded metadata dependencies
{ "@demo/lib": "1.2.0" }
```

Rules:

- A `file:` spec matches `/^file:(\s+)?/i`; the target path is resolved
  relative to the published package's source root (`~` expands to `$HOME`).
- Targets may be a workspace member directory or any local package with an
  `oh-package.json5` (also `.har`/`.tgz` archives).
- Unresolvable `file:` entries in `dependencies` fail the publish; the same in
  `devDependencies` is kept with a warning.
- Outside a workspace (no `ohpm-workspace.yaml`), no rewriting happens.

### Workspace support per command

| Command                                            | Workspace mode                                                                                                                                                        |
| -------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `install`                                          | `--workspace` installs every member, including `publish: false`; `--filter <pkgs>` selects members by exact name; combine with `--all` to install their build-profile modules |
| `update` / `up`                                    | `--workspace` updates every member; `--filter <pkgs>` selects exact names; preserves declared ranges and Git refs |
| `uninstall`                                        | `--workspace` removes named dependencies from every member; `--filter <pkgs>` selects exact names; `--no-save` preserves manifests |
| `clean`                                            | `--workspace` removes every member's installed modules and lockfiles; `--filter <pkgs>` selects exact names; `--keep-lockfile` preserves lockfiles |
| `publish` / `prepublish`                           | `file:` deps rewritten to member versions before upload; accepts a member directory (auto-pack); `--workspace`/`--filter` publish every (selected) publishable member |
| `pack`                                             | `--workspace` packs every publishable member; `--filter <pkgs>` selects; `publish: false` skipped                                                                     |
| `list`                                             | `-r/--recursive` lists every member's graph; at the workspace root all members are listed by default                                                                  |
| `version`                                          | `--workspace` unified, `--filter`, `--preid`, `version.mode` from the yaml, `publish: false` skipped                                                                  |
| `unpublish`, `info`                                | operate by package name — work from anywhere                                                                                                                          |
| `init`, `config`, `login`, `ping`, `root`, `cache` | global / cwd-scoped — not workspace-scoped                                                                                                                            |

`ohpm-rs install --workspace` works from the workspace root or any member; the
root does not need an `oh-package.json5`. `--prefix <dir>` locates the workspace
from another directory. Membership and exclusions come from `ohpm-workspace.yaml`.
An unknown filter or missing workspace fails before installing any member, and a
member installation failure makes the command fail. Named package arguments and
`--target_path` cannot be combined with `--workspace`/`--filter`.

```sh
ohpm-rs install --workspace
ohpm-rs install --filter @demo/app,@demo/lib
ohpm-rs install --workspace --all --prefix ./my-workspace
```

### Updating, uninstalling, and cleaning

These commands accept `--prefix <dir>` from outside the workspace. `--filter`
implies workspace mode and accepts comma-separated exact package names. Selected
members include `publish: false` packages, respect YAML exclusions, and run once
in path order. Invalid selections fail before changing any member; execution
stops at the first member failure. The workspace root needs no manifest and is
only processed if included as a member.

```sh
ohpm-rs update --workspace
ohpm-rs up package-a package-b --filter @demo/app,@demo/tools
ohpm-rs uninstall package-a package-b --workspace --prefix ./my-workspace
ohpm-rs uninstall package-a --filter @demo/app --no-save
ohpm-rs clean --workspace --keep-lockfile
ohpm-rs clean --filter @demo/app --prefix ./my-workspace
ohpm-rs clean --prefix ./standalone-package
```

`update` with no package names refreshes all dependencies in the selected scope.
Named updates refresh only those dependencies. Registry versions stay within the
manifest's declared range; changing that range uses `install package@version`.
Like ohpm, `update package@version` is rejected and `--latest` is not supported.
`--tag-filter <regex>` restricts updates to matching `tag:` declarations; invalid
regular expressions fail before lifecycle hooks run.

Git updates keep the original manifest declaration and refresh its resolved
commit: HEAD and branch dependencies follow new commits, tags resolve their
current target (including annotated tags), and `#semver:<range>` selects the
highest matching tag. Full commit pins stay fixed and reuse cached content even
offline. `#path:<dir>` and combined ref/subdirectory fragments remain supported.
Ordinary `install` continues to honor the lockfile's pinned commit.

Workspace update/uninstall operates only on selected members, regardless of
`install_all` or enclosing build profiles. `--all` and `update --all-modules`
belong to the build-profile project mode and cannot be combined with workspace
selection. `update --all-modules` explicitly refreshes every project module even
when `install_all=false`.

`uninstall` removes names from dependencies, devDependencies, and
dynamicDependencies, then updates links and the lockfile. `--no-save` retains
the manifest, so a later install can restore the dependencies.

Outside workspace mode, `clean` cleans the enclosing build-profile project and
its modules, or the nearest standalone package. It removes `oh_modules` and
`oh-package*-lock.json5`; `--keep-lockfile` retains all those lockfiles. It does
not remove the global cache (`cache clean` handles that).

### Versioning

`ohpm-rs version` supports two workspace modes, selectable by the `--workspace` flag or
by `version.mode` in `ohpm-workspace.yaml`:

```sh
# Unified: every workspace member is set to the same new version
# (base = the workspace root's own version, else the highest member version).
ohpm-rs version --workspace minor

# Same effect when the workspace config declares version.mode: unified.
ohpm-rs version patch                       # run from the workspace root

# Filter to specific packages (comma-separated, repeatable):
ohpm-rs version --workspace patch --filter @demo/a,@demo/b

# Independent: only the package containing the current directory is bumped,
# works inside a workspace member too.
cd packages/a && ohpm-rs version patch
```

**Pre-release versions** (beta / rc / alpha) follow npm semver:

```sh
ohpm-rs version prerelease --preid beta     # 1.0.0        -> 1.0.1-beta.0
ohpm-rs version prerelease --preid beta     # 1.0.1-beta.0 -> 1.0.1-beta.1
ohpm-rs version prerelease --preid rc       # 1.0.1-beta.1 -> 1.0.1-rc.0   (reset to rc)
ohpm-rs version prepatch  --preid rc        # 1.0.0        -> 1.0.1-rc.0
ohpm-rs version premajor  --preid beta      # 1.0.0        -> 2.0.0-beta.0
ohpm-rs version patch                       # 1.0.1-rc.0   -> 1.0.2        (drops pre-release)
ohpm-rs version 2.0.0-rc.1                  # set an exact pre-release version
```

`--preid` must match `[0-9A-Za-z-]+` (no leading zeros when numeric). The
unified-mode base version compares full semver (a release outranks a
pre-release of the same number).

### `publish: false`

A package whose `oh-package.json5` sets `"publish": false` is **not
publishable**:

- skipped by `ohpm-rs version --workspace` (and the unified mode),
- excluded from the unified base version,
- an explicit `ohpm-rs publish <file>` of such a package fails with
  `PublishForbidden`.

`exclude:` entries in `ohpm-workspace.yaml` remove a package from the workspace
entirely; `publish: false` keeps it a member (so others can still depend on it
via `file:`) but marks it non-publishable.

## The local store

ohpm-rs keeps every downloaded package in a **content-addressed store** shared
by all projects on the machine — the `cache` config directory (default
`~/.ohpm/cache`), pnpm-store aligned:

```
<cache>/
  content-v1/<alg>/<h[0:2]>/<h[2:4]>/<h[4:]>   # downloaded archives, keyed by digest
  extracted-v1/<alg>/<h[0:2]>/<h[2:4]>/<h[4:]> # shared extracted trees (hard-link mode only)
  harball/                                     # publish staging
```

The layout matches real ohpm byte-for-byte, so ohpm-rs and the reference tool
share one cache: each side reuses the other's downloads (`ohpm DEBUG: found
package ... from cache file`).

Configure the store (pnpm-style resolution: env > CLI > project `.ohpmrc` >
user `~/.ohpm/.ohpmrc` > default):

```sh
ohpm-rs config set cache /path/to/store     # persist (user rc)
OHPM_CACHE=/path/to/store ohpm-rs install   # per-invocation
ohpm-rs install --cache /path/to/store      # per-command
ohpm-rs cache path                          # print the effective store dir
```

Manage it (≈ `pnpm store`):

```sh
ohpm-rs cache path                          # effective store dir
ohpm-rs cache status                        # verify every cached archive's integrity
ohpm-rs cache add @ohos/foo@1.2.3           # pre-fetch into the store (no install)
ohpm-rs cache clean                         # drop content-v1 + harball (+ extracted-v1)
```

`cache add` accepts registry packages only (`name[@version | @tag:<tag>]`;
`tag:latest` is invalid, like the reference); repeat runs are served from the
store.

### Hard-link mode (`cache_hardlink`, default off)

By default each project extracts its own copy of a package into `oh_modules`
(reference behavior). With `cache_hardlink=true` (via `config set`,
`OHPM_CACHE_HARDLINK`, or `~/.ohpm/.ohpmrc`), the archive is extracted once
into the shared `extracted-v1` layer and every project's store dir is
hard-linked from it — pnpm's zero-copy reuse: two projects installing the same
version share the same files on disk (copy fallback on cross-device links).

> ⚠️ Hard links share inodes: a build tool that modifies files inside
> `oh_modules` would corrupt the shared layer for every project using it.
> Keep the default off unless you understand this trade-off.

## Notes on fidelity

- Upload paths: packages above `use_stream_threshold_size` (default 5 MB) go
  through `POST {registry}stream/{name}` (multipart `metadata` + `pkg_stream`);
  smaller packages go through `PUT {registry}{name}` with a JSON body carrying
  base64 `_attachments`. Both match the reference uploaders, including the
  598-locked retry (3 attempts, 30 s) and the stream→attachment fallback.
- `oh-package.json5` is parsed as JSON5; unknown fields round-trip into the
  published metadata.
- The `.tgz` (HSP) bundle path (`InterfaceHar` + `.hsp`) is implemented.
- Out of scope: script hooks, conflict resolution (strict/overrides), unified
  lockfiles, HSP packages, the `config encrypt` crypto component, and
  rayon-accelerated extraction (the pipeline currently uses `spawn_blocking` +
  a semaphore).
