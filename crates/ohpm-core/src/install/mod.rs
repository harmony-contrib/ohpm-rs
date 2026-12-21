//! The install subsystem: dependency resolution, lockfile, store and
//! `oh_modules` linking, mirroring the reference `lib/core/install/`.
//!
//! The pipeline mirrors pnpm's Rust engine (pacquet): resolution → lockfile →
//! store → linking, in a single program. `install`, `update` and `uninstall`
//! share one pipeline (`run_pipeline`), like the reference's `installModules`.

pub mod alarm;
pub mod exclusions;
pub mod filelock;
pub mod git;
pub mod graph;
pub mod hooks;
pub mod lock_record;
pub mod version_conflict;
pub mod list;
pub mod lockfile;
pub mod mtime;
pub mod modules;
pub mod parameter;
pub mod node;
pub mod overrides;
pub mod packument;
mod progress;
pub mod resolver;
pub mod root;
pub mod semver;
pub mod spec;
pub mod store;
pub mod symlink;
pub mod targets;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::config::{default::types, Config};
use crate::error::{OhpmError, Result};
use crate::registry::RegistryClient;
use progress::Progress;
pub use progress::{InstallChanges, InstallControl, InstallEvent, InstallStage, InstallStatus};
use root::InstallCommand;

/// `ohpm install` options (mirrors `lib/core/install/common/definitions.js`).
#[derive(Debug, Clone)]
pub struct InstallOptions {
    /// `--no-save` — install without writing oh-package.json5.
    pub save: bool,
    pub save_dev: bool,
    pub save_prod: bool,
    pub save_dynamic: bool,
    /// `--no-link` — copy source-code deps instead of symlinking.
    pub link: bool,
    /// `--experimental-concurrently-safe` — the tmp+rename placement (default
    /// true; the `--no-` negation falls back to direct extraction).
    pub experimental_concurrently_safe: bool,
    /// `--all` — install all project modules' dependencies.
    pub all: bool,
    /// Limit workspace operations to the selected package.
    pub module_scope: modules::ModuleScope,
    /// `--lockfile-only` (install only) — resolve dependencies and write
    /// `oh-package-lock.json5` without touching the store, `oh_modules`, or
    /// the lifecycle hooks. Packages named on the command line are still
    /// saved to `oh-package.json5`, matching pnpm's `add --lockfile-only`.
    /// `update` and `uninstall` never set it.
    pub lockfile_only: bool,
    /// Require a matching lockfile before installing. Never rewrite it.
    pub frozen_lockfile: bool,
    /// `--all-modules` (update) — act on every module root.
    pub all_modules: bool,
    /// `--tag-filter` (update) — only update tag dependencies whose tag
    /// matches this regex.
    pub tag_filter: Option<String>,
    /// `--prefix`.
    pub prefix: Option<PathBuf>,
    /// `--parameter-file` — the parameter file path (parameterization).
    pub parameter_file: Option<PathBuf>,
    /// `--target_path` — the install-targets context (Task 4).
    pub target_path: Option<PathBuf>,
    pub registry: Option<String>,
    pub fetch_timeout: Option<u64>,
    pub strict_ssl: Option<bool>,
    pub max_concurrent: Option<u64>,
    pub retry_times: Option<u32>,
    pub retry_interval: Option<u64>,
}

impl Default for InstallOptions {
    fn default() -> Self {
        InstallOptions {
            save: true,
            save_dev: false,
            save_prod: true,
            save_dynamic: false,
            link: true,
            experimental_concurrently_safe: true,
            all: false,
            module_scope: modules::ModuleScope::Project,
            lockfile_only: false,
            frozen_lockfile: false,
            all_modules: false,
            tag_filter: None,
            prefix: None,
            parameter_file: None,
            target_path: None,
            registry: None,
            fetch_timeout: None,
            strict_ssl: None,
            max_concurrent: None,
            retry_times: None,
            retry_interval: None,
        }
    }
}

/// The install outcome.
#[derive(Debug, Clone)]
pub struct InstallOutcome {
    pub module_roots: Vec<PathBuf>,
    pub installed: usize,
    pub cli_input_names: Vec<String>,
}

/// The update outcome.
#[derive(Debug, Clone)]
pub struct UpdateOutcome {
    pub module_roots: Vec<PathBuf>,
    pub installed: usize,
}

/// The uninstall outcome.
#[derive(Debug, Clone)]
pub struct UninstallOutcome {
    pub module_roots: Vec<PathBuf>,
    pub installed: usize,
}

struct PipelineOutcome {
    module_roots: Vec<PathBuf>,
    installed: usize,
    cli_input_names: Vec<String>,
}

/// `core/install/service/install.js` — `install`.
pub async fn install(
    client: &RegistryClient,
    config: &Config,
    prefix: &Path,
    args: &[String],
    opts: &InstallOptions,
) -> Result<InstallOutcome> {
    InstallControl::default()
        .install(client, config, prefix, args, opts)
        .await
}

/// `core/install/service/update.js` — `updateSymlink`.
pub async fn update(
    client: &RegistryClient,
    config: &Config,
    prefix: &Path,
    args: &[String],
    opts: &InstallOptions,
) -> Result<UpdateOutcome> {
    InstallControl::default()
        .update(client, config, prefix, args, opts)
        .await
}

/// `core/install/service/uninstall.js` — `uninstallSymlink`.
pub async fn uninstall(
    client: &RegistryClient,
    config: &Config,
    prefix: &Path,
    args: &[String],
    opts: &InstallOptions,
) -> Result<UninstallOutcome> {
    InstallControl::default()
        .uninstall(client, config, prefix, args, opts)
        .await
}

impl InstallControl {
    /// Install with progress and cooperative cancellation.
    pub async fn install(
        &self,
        client: &RegistryClient,
        config: &Config,
        prefix: &Path,
        args: &[String],
        opts: &InstallOptions,
    ) -> Result<InstallOutcome> {
        self.observe(|progress| async move {
            // The pipeline checks each requested name against the source declarations
            // before resolution. Other dependencies can still use parameterFile.
            let outcome = run_pipeline(
                client,
                config,
                prefix,
                args,
                opts,
                Some(InstallCommand::Install),
                &progress,
            )
            .await?;
            Ok(InstallOutcome {
                module_roots: outcome.module_roots,
                installed: outcome.installed,
                cli_input_names: outcome.cli_input_names,
            })
        })
        .await
    }

    /// Update with progress and cooperative cancellation.
    pub async fn update(
        &self,
        client: &RegistryClient,
        config: &Config,
        prefix: &Path,
        args: &[String],
        opts: &InstallOptions,
    ) -> Result<UpdateOutcome> {
        self.observe(|progress| async move {
            valid_cli_options("update", opts)?;
            // `PackageUtil.parse` — update arguments must not carry versions.
            for raw in args {
                if let Some(version) = root::parse_cli_pkg_version(raw) {
                    return Err(OhpmError::update_has_version(&version));
                }
            }
            let outcome = run_pipeline(
                client,
                config,
                prefix,
                args,
                opts,
                Some(InstallCommand::Update),
                &progress,
            )
            .await?;
            Ok(UpdateOutcome {
                module_roots: outcome.module_roots,
                installed: outcome.installed,
            })
        })
        .await
    }

    /// Uninstall with progress and cooperative cancellation.
    pub async fn uninstall(
        &self,
        client: &RegistryClient,
        config: &Config,
        prefix: &Path,
        args: &[String],
        opts: &InstallOptions,
    ) -> Result<UninstallOutcome> {
        self.observe(|progress| async move {
            if args.is_empty() {
                return Err(OhpmError::uninstall_no_pkg());
            }
            for raw in args {
                if let Some(version) = root::parse_cli_pkg_version(raw) {
                    return Err(OhpmError::uninstall_has_version(&version));
                }
            }
            // `uninstallSymlink` forces all save kinds so the manifest rewrite removes
            // the uninstalled packages from every dependency map.
            let mut opts = opts.clone();
            opts.save_dynamic = true;
            opts.save_dev = true;
            opts.save_prod = true;
            let outcome = run_pipeline(
                client,
                config,
                prefix,
                args,
                &opts,
                Some(InstallCommand::Uninstall),
                &progress,
            )
            .await?;
            Ok(UninstallOutcome {
                module_roots: outcome.module_roots,
                installed: outcome.installed,
            })
        })
        .await
    }
}

/// `OptionValid.js` — `validInstallOptions`/`validUnInstallOptions`/
/// `validUpdateOptions`: the CLI option validation shared by install, update
/// and uninstall (registry URL form, fetch_timeout / max_concurrent /
/// retry_times / retry_interval ranges).
pub fn valid_cli_options(command: &str, opts: &InstallOptions) -> Result<()> {
    let invalid = |result: String| OhpmError::option_invalid(command, &result);
    if opts.frozen_lockfile && (opts.lockfile_only || command != "install") {
        return Err(invalid(
            " --frozen-lockfile requires install without --lockfile-only".into(),
        ));
    }
    if let Some(filter) = &opts.tag_filter {
        regex::Regex::new(filter)
            .map_err(|error| invalid(format!(" - invalid tag-filter regex: {error}")))?;
    }
    if let Some(registry) = &opts.registry {
        let mut entries: Vec<&str> = registry.split(',').collect();
        if entries.iter().any(|e| e.trim().is_empty()) {
            entries = registry.split(',').collect();
        }
        for entry in &entries {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            let ok = (entry.starts_with("http://") || entry.starts_with("https://"))
                && url::Url::parse(entry).map(|u| u.host_str().is_some()).unwrap_or(false);
            if !ok {
                return Err(invalid(
                    " - full url with \"http:// or \"https://\".".to_string(),
                ));
            }
        }
    }
    if let Some(v) = opts.fetch_timeout {
        if let Some(msg) = valid_range("fetch_timeout", v, 10_000, 360_000) {
            return Err(invalid(msg));
        }
    }
    if let Some(v) = opts.max_concurrent {
        if let Some(msg) = valid_range("max_concurrent", v, 1, 200) {
            return Err(invalid(msg));
        }
    }
    if let Some(v) = opts.retry_times {
        if let Some(msg) = valid_range("retry_times", v as u64, 0, 5) {
            return Err(invalid(msg));
        }
    }
    if let Some(v) = opts.retry_interval {
        if let Some(msg) = valid_range("retry_interval", v, 1_000, 60_000) {
            return Err(invalid(msg));
        }
    }
    Ok(())
}

/// `validateNumberCommon` — the range message of `y()`.
fn valid_range(key: &str, value: u64, min: u64, max: u64) -> Option<String> {
    if value < min || value > max {
        Some(format!(
            " - invalid {key} value, reference value: [{min}, {max}]."
        ))
    } else {
        None
    }
}

/// Record packages named on the command line in `oh-package.json5`, using the
/// resolved specs. Shared by the normal install path and `--lockfile-only`
/// (pnpm's `add --lockfile-only` also writes the manifest).
fn save_cli_input_packages(
    graphs: &[graph::DependencyGraph],
    cli_input_names: &[String],
    prefix: &Path,
    opts: &InstallOptions,
    progress: &Progress,
) -> Result<()> {
    if cli_input_names.is_empty() {
        return Ok(());
    }
    let graph = graphs
        .iter()
        .find(|g| g.roots.iter().any(|(dir, _)| dir == prefix))
        .ok_or_else(|| OhpmError::file_not_exist(&prefix.join(crate::constants::MY_PACKAGE_JSON)))?;
    if let Some(updated) =
        root::update_command_line_input_dependencies(graph, cli_input_names, prefix)?
    {
        if root::update_pkg_json(prefix, &updated, opts, Some(cli_input_names))? {
            progress.change(|c| c.manifests_written += 1);
        }
    }
    Ok(())
}

/// Validate an install without running hooks, fetching packages or writing files.
/// Used to preflight an entire selection of independent workspace members.
pub async fn check_frozen_lockfile(
    client: &RegistryClient,
    config: &Config,
    prefix: &Path,
    opts: &InstallOptions,
) -> Result<()> {
    let opts = InstallOptions {
        frozen_lockfile: true,
        ..opts.clone()
    };
    run_pipeline(
        client,
        config,
        prefix,
        &[],
        &opts,
        None,
        &Progress::default(),
    )
    .await?;
    Ok(())
}

async fn run_pipeline(
    client: &RegistryClient,
    config: &Config,
    prefix: &Path,
    args: &[String],
    opts: &InstallOptions,
    command: Option<InstallCommand>,
    progress: &Progress,
) -> Result<PipelineOutcome> {
    let check_only = command.is_none();
    let command = command.unwrap_or(InstallCommand::Install);
    progress.stage(InstallStage::Resolving)?;
    if opts.frozen_lockfile {
        valid_cli_options("install", opts)?;
        if command != InstallCommand::Install || !args.is_empty() {
            return Err(OhpmError::option_invalid(
                "install",
                " --frozen-lockfile only supports install without package arguments",
            ));
        }
    }
    let max_concurrent = opts
        .max_concurrent
        .unwrap_or(config.get_number(types::MAX_CONCURRENT) as u64)
        .max(1) as usize;
    let retry_times = opts
        .retry_times
        .unwrap_or(config.get_number(types::RETRY_TIMES) as u32);
    let retry_interval = opts
        .retry_interval
        .unwrap_or(config.get_number(types::RETRY_INTERVAL) as u64);

    // 0. cross-process lock (`enable_cross_process_lock`, default off).
    let _lock = if check_only {
        None
    } else {
        progress
            .interruptible(filelock::OhpmLock::acquire(config, prefix))
            .await?
    };

    // 1. module roots + project root (build-profile based). The `install_all`
    // config defaults to true (`getModuleRootDirs` reads it too). Target mode
    // (`--target_path`) switches the module roots to the dependencyMap's.
    let install_all = opts.module_scope == modules::ModuleScope::Project
        && (opts.all || opts.all_modules || config.get_bool(types::INSTALL_ALL));
    let project = opts.module_scope.project(prefix);
    let project_root = project
        .as_ref()
        .map(|p| p.project_root.clone())
        .unwrap_or_else(|| prefix.to_path_buf());
    let mut targets = targets::TargetManager::new();
    if let Some(target_path) = &opts.target_path {
        targets::TargetManager::validate_target_path(&target_path.to_string_lossy())?;
        targets.init(target_path, &project_root)?;
    }
    let module_roots = if targets.is_target_mod() {
        targets::target_module_roots(&targets, prefix, install_all, project.as_ref())?
    } else {
        modules::module_roots(prefix, install_all, project.as_ref())
    };
    let lock_name = if targets.need_change_lock_file_name() {
        lockfile::lock_file_name(&targets.get_target_name())
    } else {
        lockfile::lock_file_name("")
    };

    // 1b. lifecycle hooks — preInstall / preUninstall. `--lockfile-only`
    // performs no install/update/uninstall work, so the hooks are skipped.
    let root_refs: Vec<&std::path::Path> = module_roots.iter().map(|p| p.as_path()).collect();
    if !opts.lockfile_only && !opts.frozen_lockfile {
        match command {
            InstallCommand::Install | InstallCommand::Update => {
                hooks::run_observed(&root_refs, progress, hooks::HookEvent::PreInstall)?;
            }
            InstallCommand::Uninstall => {
                hooks::run_observed(&root_refs, progress, hooks::HookEvent::PreUninstall)?;
            }
        }
    }

    progress.check()?;

    // 2. root nodes + CLI input (`getRootNodeForInstallation`: UPDATE with
    // `--all-modules`, or the prefix module, gets the CLI input handling).
    let workspace = crate::workspace::Workspace::find(prefix)?;
    // `validParameterFileConfig` — parameterization (None when not configured).
    let parameter = parameter::Parameterization::setup(config, &project_root, opts.parameter_file.as_deref())?;
    // `shouldUseUnifiedLockfile` — `enable_unified_lockfile && install_all`.
    let unified = config.get_bool(types::ENABLE_UNIFIED_LOCKFILE) && install_all;
    let module_root_set: std::collections::BTreeSet<PathBuf> = module_roots
        .iter()
        .cloned()
        .collect();
    let mut resolver = resolver::Resolver::new(
        client.clone(),
        config.clone(),
        project_root.clone(),
        workspace,
        parameter.as_ref(),
        &lock_name,
        unified,
        module_root_set,
    )?;
    if opts.frozen_lockfile {
        resolver.freeze(&module_roots)?;
    }
    resolver.progress = progress.clone();
    let resolver = Arc::new(resolver);
    let mut roots: Vec<(PathBuf, Arc<node::Node>)> = Vec::new();
    let mut cli_input_names = Vec::new();
    let handle_cli_on_all = command == InstallCommand::Update && opts.all_modules;
    for module_root in &module_roots {
        progress.check()?;
        let mut root = root::get_root_node(module_root, opts.link, project.as_ref(), parameter.as_ref())?;
        // Target mode: the module manifest may come from the dependencyMap.
        if let Some(manifest) = targets.target_module_manifest(module_root) {
            if !manifest.is_null() && manifest.as_object().is_some_and(|m| !m.is_empty()) {
                let text = serde_json::to_string(&manifest).unwrap_or_default();
                let mut manifest = crate::package::Manifest::from_json5(&text)?;
                if let Some(p) = parameter.as_ref() {
                    let mut value = manifest.to_json();
                    p.parse_value(&manifest.name, &mut value)?;
                    manifest = serde_json::from_value(value)?;
                }
                root = root::root_node_from_manifest(module_root, &manifest, opts.link, project.as_ref())?;
            }
        }
        if handle_cli_on_all || module_root == prefix {
            cli_input_names =
                root::handle_cli_input(module_root, args, &mut root, opts, command, parameter.as_ref())?;
        }
        roots.push((module_root.clone(), Arc::new(root)));
    }
    *resolver.cli_input_names.lock().unwrap() = cli_input_names.clone();
    // `syncLoadLockers` — lockers exist even when the graph ends up empty.
    resolver.ensure_lockers(&module_roots).await;

    // 2b. update: delete the matching lockfile specifiers (or clear them).
    if command == InstallCommand::Update {
        update_delete_specifiers(&resolver, &roots, &module_roots, prefix, args, opts).await;
    }

    // 2c. unified mode: dep-type propagation across the module roots
    // (`installProject`'s `setByDepTypeOrder` — dynamic > prod > dev wins).
    if unified {
        let order = |t: node::DepType| match t {
            node::DepType::Dynamic => 2,
            node::DepType::Prod => 1,
            _ => 0,
        };
        let mut best: std::collections::BTreeMap<String, node::DepType> = std::collections::BTreeMap::new();
        for (_, root) in &roots {
            for (name, req) in &root.requirements {
                if req.dep_type == node::DepType::NoSave {
                    continue;
                }
                match best.get(name) {
                    None => {
                        best.insert(name.clone(), req.dep_type);
                    }
                    Some(prev) => {
                        if order(req.dep_type) > order(*prev) {
                            best.insert(name.clone(), req.dep_type);
                        }
                    }
                }
            }
        }
        for (_, root) in roots.iter_mut() {
            let root_mut = Arc::make_mut(root);
            for (name, req) in root_mut.requirements.iter_mut() {
                if req.dep_type != node::DepType::NoSave {
                    if let Some(t) = best.get(name) {
                        req.dep_type = *t;
                    }
                }
            }
        }
    }

    // 3. graph build — one graph per module root (mirrors installMultiModules).
    let mut graphs = Vec::new();
    for (module_root, root) in &roots {
        progress.check()?;
        let graph = graph::build_graphs(
            &resolver,
            vec![(module_root.clone(), root.clone())],
            max_concurrent,
            retry_times,
            retry_interval,
            project.as_ref(),
        )
        .await?;
        graphs.push(graph);
    }

    // 3b. alarms + conflict resolution (mirrors `installModules`):
    // `recordConflictMessage` then `resolveConflictInAllGraphs` — the lockers
    // are rewritten to the max-satisfying versions; the graphs were already
    // flattened by `build_graphs` (pickNode/flatGraph consult the final cache
    // in resolve mode).
    let mut strict_alarm = crate::install::alarm::StrictConflictAlarm::new();
    {
        let versions = resolver.versions.lock().await.clone();
        let fetch_specs = resolver.fetch_specs.lock().await.clone();
        let max_versions: std::collections::BTreeMap<String, String> = resolver
            .max_satisfying
            .lock()
            .await
            .iter()
            .chain(resolver.max_local.lock().await.iter())
            .map(|(k, v)| (k.clone(), v.pinned_spec.clone()))
            .collect();
        for (graph, (module_root, _)) in graphs.iter().zip(&roots) {
            if resolver.strict_mode {
                strict_alarm.record(
                    graph,
                    &module_root.to_string_lossy(),
                    &versions,
                    &fetch_specs,
                    &max_versions,
                );
            }
        }
        if resolver.resolve_conflict {
            for (graph, (module_root, _)) in graphs.iter().zip(&roots) {
                resolver
                    .resolve_conflict_to_lockfile(module_root, graph)
                    .await?;
            }
        }
    }
    if resolver.strict_mode {
        strict_alarm.print();
    }

    // 3c. name-consistency alarms — `enforce_dependency_key` or the
    // build-profile OHMUrl config makes the inconsistencies an error.
    let enforce = config.get_bool(types::ENFORCE_DEPENDENCY_KEY)
        || project.as_ref().map(|p| p.use_ohmurl()).unwrap_or(false);
    let mut name_alarm = crate::install::alarm::NameInconsistencyAlarm::new(enforce);
    let mut case_alarm = crate::install::alarm::CaseInconsistencyAlarm::new();
    for graph in &graphs {
        name_alarm.record(graph);
        case_alarm.record(graph);
    }
    name_alarm.print()?;
    case_alarm.print();

    if opts.frozen_lockfile {
        progress.stage(InstallStage::Verifying)?;
        resolver.verify_frozen().await?;
        if check_only {
            return Ok(PipelineOutcome {
                module_roots,
                installed: 0,
                cli_input_names,
            });
        }
        hooks::run_observed(&root_refs, progress, hooks::HookEvent::PreInstall)?;
        resolver.materialize_frozen_git().await?;
    }

    // 3d. `--lockfile-only`: resolve, save explicitly requested packages, and
    // flush the lockers, then return before the store (4), symlink (5),
    // install-record (6), post-hook (7b), lockfile flush (8) and empty-dir
    // cleanup (9) phases. Like pnpm's `add --lockfile-only`, packages named on
    // the command line are still recorded in `oh-package.json5`; nothing else
    // in the manifest is rewritten.
    if opts.lockfile_only {
        progress.stage(InstallStage::Persisting)?;
        if command == InstallCommand::Install {
            save_cli_input_packages(&graphs, &cli_input_names, prefix, opts, progress)?;
        }
        resolver.flush_lockers().await?;
        return Ok(PipelineOutcome {
            module_roots,
            installed: 0,
            cli_input_names,
        });
    }

    // 4. install phase (download/extract into the store).
    let mut store = store::StoreContext::new(
        client.clone(),
        config.clone(),
        project_root.clone(),
        max_concurrent,
        opts.experimental_concurrently_safe,
    );
    store.progress = progress.clone();
    let store = Arc::new(store);
    for graph in &graphs {
        progress.check()?;
        store::install_phase(&store, graph).await?;
    }
    let installed = store.installed_count().await;

    // 5. symlink phase + phantom cleanup + tmp cleanup.
    progress.report(InstallStage::Linking, 0, Some(graphs.len()))?;
    progress.change(|c| c.linking_started = true);
    for (index, graph) in graphs.iter().enumerate() {
        symlink::symlink_phase(&store, graph).await?;
        progress.change(|c| c.modules_linked += 1);
        progress.report(InstallStage::Linking, index + 1, Some(graphs.len()))?;
    }
    let keep_names: std::collections::BTreeSet<String> = graphs
        .iter()
        .flat_map(|g| g.max_satisfying_names())
        .collect();
    symlink::clean_phantom_links(&project_root, &keep_names)?;
    store::delete_useless_tmp_dir(&project_root)?;

    // Last safe stop before the record, manifests, hooks and lockers.
    progress.stage(InstallStage::Persisting)?;

    // 6. install record (`oh_modules/.ohpm/lock.json5`).
    let settings = lock_record::LockSettings {
        resolve_conflict: lock_record::need_resolve_conflict(config),
        resolve_conflict_strict: config.get_bool(types::RESOLVE_CONFLICT_STRICT),
        install_all,
    };
    let record = lock_record::resolve(
        &graphs,
        &project_root,
        &settings,
        resolver.overrides.as_ref(),
        resolver.exclusions.lock().await.as_ref(),
        unified,
        &*resolver.unified_module_depended.lock().await,
    );
    if lock_record::write_lock_record(&project_root, &record)? {
        progress.change(|c| c.record_written = true);
    }

    // 7. manifest update (command-dependent). Target mode writes the resolved
    // module manifests into `<target>/resolve-conflict/<module>`
    // (`savePackageJsonOfResolveConflict`).
    if targets.is_target_mod()
        && command == InstallCommand::Install
        && opts.save
        && !opts.frozen_lockfile
    {
        for (module_root, root) in &roots {
            let dir = targets.get_resolve_conflict_path(module_root);
            std::fs::create_dir_all(&dir)?;
            let manifest_path = dir.join(crate::constants::MY_PACKAGE_JSON);
            let mut manifest: serde_json::Value = std::fs::read_to_string(&manifest_path)
                .ok()
                .and_then(|t| json5::from_str(&t).ok())
                .unwrap_or_else(|| {
                    targets
                        .target_module_manifest(module_root)
                        .unwrap_or_else(|| serde_json::json!({}))
                });
            for key in ["dependencies", "devDependencies", "dynamicDependencies"] {
                let Some(map) = manifest.get_mut(key).and_then(|m| m.as_object_mut()) else {
                    continue;
                };
                for (name, spec) in map.iter_mut() {
                    let Some(req) = root.requirements.get(name) else {
                        continue;
                    };
                    // `d()` — the resolved version from the locker (local deps
                    // keep their path spec).
                    if crate::install::spec::is_local_dependency(&req.spec) {
                        continue;
                    }
                    let rel = crate::install::lockfile::relative_spec(module_root, &req.spec);
                    if let Some(locked) = resolver
                        .with_locker(module_root, |locker| locker.get_lock_spec(name, &rel))
                        .await
                    {
                        if let Ok((_, version)) = crate::install::lockfile::parse_spec_key(&locked) {
                            *spec = serde_json::Value::String(version);
                        }
                    }
                }
            }
            std::fs::write(&manifest_path, serde_json::to_string_pretty(&manifest)?)?;
            progress.change(|c| c.manifests_written += 1);
        }
    }
    match command {
        InstallCommand::Install => {
            save_cli_input_packages(&graphs, &cli_input_names, prefix, opts, progress)?;
        }
        InstallCommand::Update => {
            let targets: Vec<PathBuf> = if opts.all_modules {
                module_roots.clone()
            } else {
                vec![prefix.to_path_buf()]
            };
            for module_root in &targets {
                if let Some((_, root)) = roots.iter().find(|(d, _)| d == module_root) {
                    if root::update_pkg_json(module_root, &root.requirements, opts, None)? {
                        progress.change(|c| c.manifests_written += 1);
                    }
                }
            }
        }
        InstallCommand::Uninstall => {
            if let Some((_, root)) = roots.iter().find(|(d, _)| d == prefix) {
                if root::update_pkg_json(prefix, &root.requirements, opts, None)? {
                    progress.change(|c| c.manifests_written += 1);
                }
            }
        }
    }

    // 7b. lifecycle hooks — postInstall / postUninstall.
    match command {
        InstallCommand::Install | InstallCommand::Update => {
            hooks::run_observed(&root_refs, progress, hooks::HookEvent::PostInstall)?;
        }
        InstallCommand::Uninstall => {
            hooks::run_observed(&root_refs, progress, hooks::HookEvent::PostUninstall)?;
        }
    }

    // 8. flush the lockers (oh-package-lock.json5).
    if !opts.frozen_lockfile {
        resolver.flush_lockers().await?;
    }

    // 9. cleanup: empty oh_modules dirs.
    for module_root in &module_roots {
        store::delete_empty_oh_modules_dir(module_root)?;
    }

    Ok(PipelineOutcome {
        module_roots,
        installed,
        cli_input_names,
    })
}

/// `update.js` — delete the lockfile specifiers of the packages being updated
/// (or clear all specifiers for `update` with no arguments).
async fn update_delete_specifiers(
    resolver: &Arc<resolver::Resolver>,
    roots: &[(PathBuf, Arc<node::Node>)],
    module_roots: &[PathBuf],
    prefix: &Path,
    args: &[String],
    opts: &InstallOptions,
) {
    let has_targets = !args.is_empty() || opts.tag_filter.is_some();
    if !has_targets {
        // `clearSpecifiers(prefix, options)` — all lockers when --all-modules.
        if opts.all_modules {
            for module_root in module_roots {
                resolver.clear_specifiers(module_root).await;
            }
        } else {
            resolver.clear_specifiers(prefix).await;
        }
        return;
    }
    let targets: Vec<PathBuf> = if opts.all_modules {
        module_roots.to_vec()
    } else {
        vec![prefix.to_path_buf()]
    };
    let filter = opts
        .tag_filter
        .as_ref()
        .and_then(|f| regex::Regex::new(f).ok());
    for module_root in &targets {
        let Some((_, root)) = roots.iter().find(|(d, _)| d == module_root) else {
            continue;
        };
        // `pkgs ? keys filtered by pkgs : all keys`
        let names: Vec<String> = if args.is_empty() {
            root.requirements.keys().cloned().collect()
        } else {
            args.iter()
                .filter(|a| root.requirements.contains_key(*a))
                .cloned()
                .collect()
        };
        for name in names {
            let spec = root.requirements[&name].spec.clone();
            if let Some(filter) = &filter {
                // `isStandardTagDependency(spec) && filter.test(tag)`
                if !crate::install::spec::is_standard_tag_dependency(&spec) {
                    continue;
                }
                let tag = &spec[crate::constants::TAG_PREFIX.len()..];
                if !filter.is_match(tag) {
                    continue;
                }
            }
            resolver
                .delete_specifier(module_root, &format!("{name}@{spec}"))
                .await;
        }
    }
}

/// Whether the install root has a manifest (the CLI validates the prefix).
pub fn has_manifest(prefix: &Path) -> bool {
    prefix.join(crate::constants::MY_PACKAGE_JSON).is_file()
}
