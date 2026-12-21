//! Read-only dependency audit against an explicitly supplied local JSON feed.
//! Resolution follows v3 lockfile edges without contacting the registry.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use node_semver::{Range, Version};
use serde::{Deserialize, Serialize};

use crate::constants::LOCK_JSON;
use crate::install::lockfile::{relative_spec, LockPkg, LOCKFILE_VERSION};
use crate::install::modules::{module_roots, ProjectBuildProfile};
use crate::install::root::get_root_node;
use crate::install::spec::{parse_dependency, validate_name};
use crate::{OhpmError, Result};

/// Only a complete comparison against a nonempty feed can return NoMatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum AuditStatus {
    NotConfigured,
    Unavailable,
    NoData,
    InvalidGraph,
    NoMatch,
    Findings,
}

/// One advisory and a shortest locked path from a direct dependency to it.
#[derive(Debug, Serialize)]
#[non_exhaustive]
pub struct Finding {
    pub package: String,
    pub version: String,
    pub advisory_id: String,
    /// Manifest directory relative to the audited project.
    pub module: PathBuf,
    /// Lockfile package keys, starting with the direct dependency.
    pub path: Vec<String>,
}

/// The source applies to every finding. Incomplete audits carry a diagnostic.
#[derive(Debug, Serialize)]
#[non_exhaustive]
pub struct AuditReport {
    pub status: AuditStatus,
    pub source: Option<PathBuf>,
    pub findings: Vec<Finding>,
    pub detail: Option<String>,
}

impl AuditReport {
    /// Read the committed dependency graph and a version 1 advisory file.
    /// No installation, hooks, network requests or cache writes are performed.
    pub fn read(prefix: &Path, source: Option<&Path>) -> Self {
        let incomplete = |status, detail: String| Self {
            status,
            source: source.map(Path::to_owned),
            findings: Vec::new(),
            detail: Some(detail),
        };
        let Some(path) = source else {
            return incomplete(
                AuditStatus::NotConfigured,
                "No advisory file configured".into(),
            );
        };
        let feed = match Feed::read(path) {
            Err(error) => return incomplete(AuditStatus::Unavailable, error.to_string()),
            Ok(feed) if feed.is_empty() => {
                return incomplete(
                    AuditStatus::NoData,
                    "The advisory file contains no entries".into(),
                );
            }
            Ok(feed) => feed,
        };
        match LockedGraph::audit(prefix, &feed) {
            Err(error) => incomplete(AuditStatus::InvalidGraph, error.to_string()),
            Ok(findings) => Self {
                status: if findings.is_empty() {
                    AuditStatus::NoMatch
                } else {
                    AuditStatus::Findings
                },
                source: Some(path.to_owned()),
                findings,
                detail: None,
            },
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Feed {
    version: u32,
    advisories: Vec<Advisory>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Advisory {
    id: String,
    package: String,
    range: String,
}

type Index = BTreeMap<String, BTreeMap<String, Range>>;

impl Feed {
    fn read(path: &Path) -> Result<Index> {
        let text = std::fs::read_to_string(path)?;
        if text.trim().is_empty() {
            return Ok(Index::new());
        }
        let feed: Self = serde_json::from_str(&text)?;
        if feed.version != 1 {
            return Err(OhpmError::new(
                "InvalidAdvisories",
                "Unsupported advisory file version",
            ));
        }
        let mut index = Index::new();
        for entry in feed.advisories {
            validate_name(&entry.package)?;
            if entry.id.trim().is_empty() || entry.range.trim().is_empty() {
                return Err(OhpmError::new(
                    "InvalidAdvisories",
                    "Missing advisory ID or range",
                ));
            }
            let range = Range::parse(&entry.range).map_err(|_| {
                OhpmError::new(
                    "InvalidAdvisories",
                    format!("Invalid range for {}", entry.id),
                )
            })?;
            if index
                .entry(entry.package)
                .or_default()
                .insert(entry.id, range)
                .is_some()
            {
                return Err(OhpmError::new(
                    "InvalidAdvisories",
                    "Duplicate advisory ID for package",
                ));
            }
        }
        Ok(index)
    }
}

// A tolerant install-time reader can discard malformed maps and resolve them
// again. An audit must fail closed instead of interpreting those as empty.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LockedGraph {
    lockfile_version: u64,
    #[serde(default)]
    meta: Meta,
    specifiers: BTreeMap<String, String>,
    packages: BTreeMap<String, LockPkg>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Meta {
    #[serde(default)]
    enable_unified_lockfile: bool,
}

fn invalid(message: impl Into<String>) -> OhpmError {
    OhpmError::new("InvalidAuditGraph", message)
}

impl LockedGraph {
    fn audit(prefix: &Path, feed: &Index) -> Result<Vec<Finding>> {
        let root = std::fs::canonicalize(prefix)?;
        let path = root.join(LOCK_JSON);
        let text = std::fs::read_to_string(&path)
            .map_err(|e| invalid(format!("{}: {e}", path.display())))?;
        let graph: Self = json5::from_str(&text)?;
        if graph.lockfile_version != LOCKFILE_VERSION {
            return Err(invalid("Expected a v3 lockfile"));
        }
        let project = ProjectBuildProfile::load(&root);
        let mut modules = module_roots(&root, graph.meta.enable_unified_lockfile, project.as_ref());
        modules.sort();
        modules.dedup();
        let mut findings = Vec::new();
        let mut reached = BTreeSet::new();
        let mut used = BTreeSet::new();
        for dir in modules {
            let module = dir.strip_prefix(&root).unwrap_or(&dir);
            let module = if module.as_os_str().is_empty() {
                Path::new(".")
            } else {
                module
            };
            let manifest = get_root_node(&dir, true, project.as_ref(), None)?;
            for (name, req) in manifest.requirements {
                let direct = graph.pin(&root, &dir, &name, &req.spec, &mut used)?;
                // A separate predecessor tree per direct dependency retains
                // distinct entry points without expanding cycles or diamonds.
                let mut parents = BTreeMap::from([(direct, None)]);
                let mut queue = VecDeque::from([direct]);
                while let Some(pin) = queue.pop_front() {
                    reached.insert(pin);
                    let pkg = &graph.packages[pin];
                    let version = Version::parse(&pkg.version)
                        .map_err(|_| invalid(format!("Invalid locked version for {pin}")))?;
                    if let Some(entries) = feed.get(&pkg.name) {
                        for (id, range) in entries {
                            if range.satisfies(&version) {
                                findings.push(Finding {
                                    package: pkg.name.clone(),
                                    version: pkg.version.clone(),
                                    advisory_id: id.clone(),
                                    module: module.to_owned(),
                                    path: dependency_path(&parents, pin),
                                });
                            }
                        }
                    }
                    let base = match pkg.registry_type.as_str() {
                        "local" | "workspace" => root.join(&pkg.resolved),
                        _ => root.clone(),
                    };
                    for (name, spec) in pkg
                        .dependencies
                        .iter()
                        .chain(&pkg.dev_dependencies)
                        .chain(&pkg.dynamic_dependencies)
                    {
                        let child = graph.pin(&root, &base, name, spec, &mut used)?;
                        if let std::collections::btree_map::Entry::Vacant(entry) =
                            parents.entry(child)
                        {
                            entry.insert(Some(pin));
                            queue.push_back(child);
                        }
                    }
                }
            }
        }
        if used.len() != graph.specifiers.len() {
            return Err(invalid("Lockfile contains unreachable specifiers"));
        }
        if reached.len() != graph.packages.len() {
            return Err(invalid("Lockfile contains unreachable packages"));
        }
        Ok(findings)
    }

    fn pin<'a>(
        &'a self,
        root: &Path,
        base: &Path,
        name: &str,
        spec: &str,
        used: &mut BTreeSet<&'a str>,
    ) -> Result<&'a str> {
        let parsed = parse_dependency(&format!("{name}@{spec}"), base)?;
        let key = format!("{name}@{}", relative_spec(root, &parsed.fetch_spec));
        let (key, pin) = self
            .specifiers
            .get_key_value(&key)
            .ok_or_else(|| invalid(format!("Missing specifier {key}")))?;
        used.insert(key);
        let pkg = self
            .packages
            .get(pin)
            .ok_or_else(|| invalid(format!("Missing locked package {pin}")))?;
        validate_name(&pkg.name)?;
        if !matches!(pkg.registry_type.as_str(), "workspace" | "git" | "local")
            && (pin != &format!("{}@{}", pkg.name, pkg.version)
                || parsed.alias_target.as_deref().unwrap_or(name) != pkg.name)
        {
            return Err(invalid(format!("Inconsistent package identity for {pin}")));
        }
        Ok(pin)
    }
}

fn dependency_path<'a>(
    parents: &BTreeMap<&'a str, Option<&'a str>>,
    mut pin: &'a str,
) -> Vec<String> {
    let mut path = vec![pin.to_owned()];
    while let Some(parent) = parents[pin] {
        path.push(parent.to_owned());
        pin = parent;
    }
    path.reverse();
    path
}
