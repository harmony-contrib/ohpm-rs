//! HAR packaging: build a `<name>-<version>.har` from a source directory.
//!
//! A HAR is a gzip-compressed tar with a `package/` prefix containing the
//! module's sources (`oh-package.json5`, `src/**`, `index.ets`, ...). File
//! inclusion follows the hvigor conventions:
//!
//! * tool/generated directories are always excluded (`oh_modules`,
//!   `node_modules`, `.hvigor`, `.git`, ...),
//! * a gitignore-style [`.ohpmignore`](https://developer.huawei.com/consumer/cn/forum/topic/0201145899734297171)
//!   file at the module root filters out additional files.

use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};

use crate::constants::{HAR_SUFFIX, MY_PACKAGE_JSON};
use crate::error::{OhpmError, Result};
use crate::filesystem::DirectoryLink;
use crate::package::Manifest;
use crate::paths::PackagePath;
use crate::publish::validate;
use sha2::{Digest, Sha256};

/// Result of a successful pack.
#[derive(Debug, Clone)]
pub struct PackOutcome {
    pub har_path: PathBuf,
    pub entry_count: usize,
    pub size_bytes: u64,
    pub name: String,
    pub version: String,
}

/// Directory names excluded at any depth: tool/generated/build output dirs.
const EXCLUDED_DIRS: [&str; 10] = [
    "oh_modules",
    "node_modules",
    ".hvigor",
    ".git",
    ".idea",
    ".ohpm",
    ".tmp",
    ".cxx", // CMake cache
    "build", // hvigor build outputs
    "target", // Rust build outputs
];

/// File names excluded anywhere in the tree.
fn excluded_file(name: &str) -> bool {
    name == ".DS_Store"
        || name == "oh-package-lock.json5"
        || name == ".ohpmignore"
        || name.to_lowercase().ends_with(HAR_SUFFIX)
}

/// A parsed `.ohpmignore` rule.
struct IgnoreRule {
    negated: bool,
    pattern: glob::Pattern,
    has_slash: bool,
    dir_only: bool,
}

/// Gitignore-style matcher for `.ohpmignore`.
#[derive(Default)]
struct IgnoreMatcher {
    rules: Vec<IgnoreRule>,
}

impl IgnoreMatcher {
    fn parse(text: &str) -> Self {
        let mut rules = Vec::new();
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (negated, body) = match line.strip_prefix('!') {
                Some(rest) => (true, rest.trim()),
                None => (false, line),
            };
            if body.is_empty() {
                continue;
            }
            let dir_only = body.ends_with('/');
            let body = body.trim_end_matches('/');
            let Ok(pattern) = glob::Pattern::new(body) else {
                continue;
            };
            rules.push(IgnoreRule {
                negated,
                pattern,
                has_slash: body.contains('/'),
                dir_only,
            });
        }
        Self { rules }
    }

    /// Whether `rel` (a path relative to the module root) is ignored.
    fn is_ignored(&self, rel: &str, is_dir: bool) -> bool {
        let mut ignored = false;
        let base = rel.rsplit('/').next().unwrap_or(rel);
        for rule in &self.rules {
            if rule.dir_only && !is_dir {
                continue;
            }
            let matched = rule.pattern.matches(rel)
                || (!rule.has_slash && rule.pattern.matches(base));
            if matched {
                ignored = !rule.negated;
            }
        }
        ignored
    }
}

/// Compatibility entry point using the original file selection rules.
pub fn pack(source: &Path, output_dir: &Path) -> Result<PackOutcome> {
    PackOptions::default().pack(source, output_dir)
}

/// Policy for symbolic links and directory junctions found under the selected root.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub enum LinkPolicy {
    /// Follow targets anywhere and skip broken links and cycles (legacy behavior).
    #[default]
    Follow,
    /// Fail on any encountered link, including a link to another module file.
    Reject,
    /// Require a resolvable target inside the canonical module directory.
    WithinModule,
}

impl LinkPolicy {
    fn error(rel: &str, reason: &str) -> OhpmError {
        OhpmError::new("PackLinkError", format!("{rel}: {reason}"))
    }

    /// None means a broken link skipped in compatibility mode.
    fn resolve(
        self,
        root: &Path,
        path: &Path,
        rel: &str,
        metadata: &std::fs::Metadata,
    ) -> Result<Option<PathBuf>> {
        if !metadata.file_type().is_symlink() && !DirectoryLink::is_directory_link(metadata) {
            return Ok(Some(path.to_owned()));
        }
        if self == Self::Reject {
            return Err(Self::error(rel, "links are disabled"));
        }
        let target = match PackagePath::canonicalize(path) {
            Ok(target) => target,
            Err(_) if self == Self::Follow => return Ok(None),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(Self::error(rel, "broken link"));
            }
            Err(e) => {
                return Err(Self::error(
                    rel,
                    &format!("cannot resolve link (cycle or inaccessible target): {e}"),
                ));
            }
        };
        if self == Self::WithinModule && !target.starts_with(root) {
            return Err(Self::error(rel, "link target is outside the module"));
        }
        Ok(Some(target))
    }

    // The manifest and ignore file are read before the walker visits their entries.
    fn control_file(self, root: &Path, name: &str) -> Result<PathBuf> {
        let path = root.join(name);
        if self == Self::Follow {
            return Ok(path);
        }
        match std::fs::symlink_metadata(&path) {
            Ok(meta) => self
                .resolve(root, &path, name, &meta)?
                .ok_or_else(|| Self::error(name, "broken link")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(path),
            Err(e) => Err(e.into()),
        }
    }
}

/// Additional exclusions are opt-in for compatibility with existing packages.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct PackOptions {
    /// Applied before reading control files and during both preview and export.
    pub link_policy: LinkPolicy,
    /// Skip local environment and registry settings at every depth.
    pub exclude_local_config: bool,
    /// Skip registry credentials, key files and keystores by name.
    pub exclude_credentials: bool,
    /// Skip the output subtree when it is distinct from the module root.
    pub exclude_output_dir: bool,
}

impl PackOptions {
    /// Inspect a package without creating directories, files or a cache.
    pub fn preview(&self, source: &Path, output_dir: &Path) -> Result<PackPlan> {
        let source = PackagePath::canonicalize(source)?;
        let output = std::path::absolute(output_dir)?;
        let inventory = Inventory::scan(&source, &output, self)?;
        let fingerprints = inventory.fingerprints()?;
        Ok(PackPlan {
            source,
            output,
            options: self.clone(),
            inventory,
            fingerprints,
        })
    }

    /// Pack immediately using the same selection as preview, without a review interval.
    pub fn pack(&self, source: &Path, output_dir: &Path) -> Result<PackOutcome> {
        Inventory::scan(&PackagePath::canonicalize(source)?, output_dir, self)?.write()
    }

    fn sensitive(&self, name: &str) -> Option<Exclusion> {
        if !self.exclude_local_config && !self.exclude_credentials {
            return None;
        }
        let name = name.to_ascii_lowercase();
        let rc = matches!(
            name.as_str(),
            ".ohpmrc" | ".npmrc" | ".yarnrc" | ".yarnrc.yml"
        );
        if self.exclude_local_config
            && (rc
                || matches!(name.as_str(), "local.properties" | ".env")
                || name.starts_with(".env."))
        {
            return Some(Exclusion::LocalConfig);
        }
        if self.exclude_credentials
            && (rc
                || matches!(
                    name.as_str(),
                    ".netrc"
                        | "_netrc"
                        | ".ssh"
                        | ".git-credentials"
                        | "id_rsa"
                        | "id_ed25519"
                        | "id_ecdsa"
                )
                || [".pem", ".key", ".p12", ".pfx", ".jks", ".keystore"]
                    .iter()
                    .any(|ext| name.ends_with(ext)))
        {
            return Some(Exclusion::Credentials);
        }
        None
    }
}

/// Reason an entry or an entire subtree was skipped.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Exclusion {
    BuiltIn,
    IgnoreFile,
    LocalConfig,
    Credentials,
    OutputDirectory,
    BrokenLink,
    Cycle,
}

/// Immutable selection and input fingerprints for a confirmation dialog.
#[derive(Debug)]
pub struct PackPlan {
    source: PathBuf,
    output: PathBuf,
    options: PackOptions,
    inventory: Inventory,
    fingerprints: BTreeMap<String, [u8; 32]>,
}

impl PackPlan {
    /// Sorted archive entry names including the package/ prefix.
    pub fn entries(&self) -> impl ExactSizeIterator<Item = &str> {
        self.inventory.files.keys().map(String::as_str)
    }

    /// Module-relative paths. An excluded directory represents its entire subtree.
    pub fn excluded(&self) -> &BTreeMap<String, Exclusion> {
        &self.inventory.excluded
    }

    /// Destination of the reviewed archive.
    pub fn har_path(&self) -> &Path {
        &self.inventory.har_path
    }

    /// Revalidate inputs before publishing a complete archive.
    pub fn write(self) -> Result<PackOutcome> {
        let stale = || {
            OhpmError::new(
                "PackPlanStale",
                "Pack inputs changed. Preview the module again.",
            )
        };
        let current = Inventory::scan(&self.source, &self.output, &self.options)
            .map_err(|e| stale().with_detail(&e.to_string()))?;
        if current != self.inventory
            || current.fingerprints().map_err(|_| stale())? != self.fingerprints
        {
            return Err(stale());
        }
        current.write()
    }
}

#[derive(Debug, PartialEq)]
struct Inventory {
    name: String,
    version: String,
    har_path: PathBuf,
    files: BTreeMap<String, PathBuf>,
    excluded: BTreeMap<String, Exclusion>,
    manifest_hash: [u8; 32],
    ignore_hash: [u8; 32],
}

impl Inventory {
    fn scan(source: &Path, output: &Path, options: &PackOptions) -> Result<Self> {
        let manifest_path = options.link_policy.control_file(source, MY_PACKAGE_JSON)?;
        let text = std::fs::read_to_string(&manifest_path).map_err(|e| {
            OhpmError::new(
                "ManifestNotFound",
                format!(
                    "No {} found in \"{}\": {e}",
                    MY_PACKAGE_JSON,
                    source.display()
                ),
            )
        })?;
        let manifest = Manifest::from_json5(&text)?;
        validate::validate_manifest_basics(&manifest)?;
        let flat_name = manifest.name.replace('/', "-").replace('@', "");
        let ignore = options.link_policy.control_file(source, ".ohpmignore")?;
        let rules = match std::fs::read_to_string(&ignore) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e.into()),
        };
        let matcher = IgnoreMatcher::parse(&rules);
        let mut inventory = Inventory {
            har_path: output.join(format!("{flat_name}-{}{}", manifest.version, HAR_SUFFIX)),
            name: manifest.name,
            version: manifest.version,
            files: BTreeMap::new(),
            excluded: BTreeMap::new(),
            manifest_hash: Sha256::digest(text).into(),
            ignore_hash: Sha256::digest(rules).into(),
        };
        let excluded_output = if options.exclude_output_dir && output.exists() {
            let dir = PackagePath::canonicalize(output)?;
            (!source.starts_with(&dir)).then_some(dir)
        } else {
            None
        };
        let mut walker = Walker {
            options,
            matcher,
            inventory: &mut inventory,
            excluded_output,
            chain: vec![source.to_owned()],
        };
        walker.walk(source, "")?;
        Ok(inventory)
    }

    fn fingerprints(&self) -> Result<BTreeMap<String, [u8; 32]>> {
        self.files
            .iter()
            .map(|(entry, path)| {
                let mut hash = Sha256::new();
                std::io::copy(&mut File::open(path)?, &mut hash)?;
                Ok((entry.clone(), hash.finalize().into()))
            })
            .collect()
    }

    fn write(self) -> Result<PackOutcome> {
        let parent = self.har_path.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(parent)?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        let enc = flate2::write::GzEncoder::new(temp.as_file_mut(), flate2::Compression::default());
        let mut tar = tar::Builder::new(enc);
        let mut size_bytes = 0;
        for (entry, path) in &self.files {
            let mut file = File::open(path)?;
            size_bytes += file.metadata()?.len();
            tar.append_file(entry, &mut file)
                .map_err(|e| OhpmError::new("PackWriteError", format!("{entry}: {e}")))?;
        }
        tar.into_inner()?.finish()?;
        temp.persist(&self.har_path)
            .map_err(|e| OhpmError::new("PackWriteError", e.error.to_string()))?;
        Ok(PackOutcome {
            har_path: self.har_path,
            entry_count: self.files.len(),
            size_bytes,
            name: self.name,
            version: self.version,
        })
    }
}

struct Walker<'a> {
    options: &'a PackOptions,
    inventory: &'a mut Inventory,
    matcher: IgnoreMatcher,
    excluded_output: Option<PathBuf>,
    chain: Vec<PathBuf>,
}

impl Walker<'_> {
    fn walk(&mut self, dir: &Path, prefix: &str) -> Result<()> {
        let mut children = std::fs::read_dir(dir)?
            .map(|e| e.map(|e| e.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        children.sort();
        for path in children {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| OhpmError::new("PackPathError", "Archive names must be UTF-8"))?;
            let rel = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}/{name}")
            };
            let meta = std::fs::symlink_metadata(&path)?;
            let policy = self.options.link_policy;
            let Some(target) = policy.resolve(&self.chain[0], &path, &rel, &meta)? else {
                log::warn!("skip broken symlink {rel} while packing");
                self.inventory.excluded.insert(rel, Exclusion::BrokenLink);
                continue;
            };
            let is_dir = target.is_dir();
            let reason = if self
                .excluded_output
                .as_ref()
                .is_some_and(|out| target.starts_with(out))
            {
                Some(Exclusion::OutputDirectory)
            } else if let Some(reason) = self.options.sensitive(name).or_else(|| {
                target
                    .strip_prefix(&self.chain[0])
                    .unwrap_or(&target)
                    .components()
                    .filter_map(|c| c.as_os_str().to_str())
                    .find_map(|n| self.options.sensitive(n))
            }) {
                Some(reason)
            } else if (is_dir && EXCLUDED_DIRS.contains(&name)) || (!is_dir && excluded_file(name))
            {
                Some(Exclusion::BuiltIn)
            } else if self.matcher.is_ignored(&rel, is_dir) {
                Some(Exclusion::IgnoreFile)
            } else if is_dir && self.chain.contains(&target) {
                if policy != LinkPolicy::Follow {
                    return Err(LinkPolicy::error(&rel, "directory link cycle"));
                }
                Some(Exclusion::Cycle)
            } else {
                None
            };
            if let Some(reason) = reason {
                self.inventory.excluded.insert(rel, reason);
            } else if is_dir {
                self.chain.push(target.clone());
                self.walk(&target, &rel)?;
                self.chain.pop();
            } else if target.is_file() {
                self.inventory
                    .files
                    .insert(format!("package/{rel}"), target);
            } else {
                return Err(OhpmError::new(
                    "PackPathError",
                    format!("{rel}: expected a regular file"),
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive;
    use tempfile::TempDir;

    fn write(dir: &Path, rel: &str, content: &str) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    }

    fn pack_fixture() -> (TempDir, TempDir) {
        let src = TempDir::new().unwrap();
        write(&src.path(), "oh-package.json5", "{ name: \"@ohos-rs/ability\", version: \"1.0.0\" }\n");
        write(&src.path(), "index.ets", "export {};\n");
        write(&src.path(), "src/main/ets/a.ets", "// a\n");
        // default excludes
        write(&src.path(), "oh_modules/dep/index.ets", "// dep\n");
        write(&src.path(), "node_modules/x/index.ets", "// x\n");
        write(&src.path(), ".hvigor/cache/f", "x");
        write(&src.path(), ".DS_Store", "junk");
        write(&src.path(), "nested.har", "not a real har");
        write(&src.path(), "oh-package-lock.json5", "{}");
        let out = TempDir::new().unwrap();
        (src, out)
    }

    #[test]
    fn pack_basic_contents_and_default_excludes() {
        let (src, out) = pack_fixture();
        let result = pack(src.path(), out.path()).unwrap();
        assert_eq!(result.name, "@ohos-rs/ability");
        assert_eq!(result.version, "1.0.0");
        assert_eq!(
            result.har_path.file_name().unwrap().to_string_lossy(),
            "ohos-rs-ability-1.0.0.har"
        );

        let entries = archive::list(&result.har_path).unwrap();
        let paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
        assert!(paths.contains(&"package/oh-package.json5"));
        assert!(paths.contains(&"package/index.ets"));
        assert!(paths.contains(&"package/src/main/ets/a.ets"));
        // default excludes
        assert!(!paths.iter().any(|p| p.contains("oh_modules")));
        assert!(!paths.iter().any(|p| p.contains("node_modules")));
        assert!(!paths.iter().any(|p| p.contains(".hvigor")));
        assert!(!paths.iter().any(|p| p.contains(".DS_Store")));
        assert!(!paths.iter().any(|p| p.ends_with(".har") && *p != "package/oh-package.json5"));
        assert!(!paths.iter().any(|p| p.contains("oh-package-lock.json5")));
        assert_eq!(result.entry_count, 3);
    }

    #[test]
    fn ohpmignore_patterns() {
        let (src, out) = pack_fixture();
        write(
            &src.path(),
            ".ohpmignore",
            "# comment\nbuild/\n*.map\ndocs/**\n!docs/keep.md\n",
        );
        write(&src.path(), "build/gen.txt", "x");
        write(&src.path(), "src/bundle.js.map", "x");
        write(&src.path(), "docs/a.md", "x");
        write(&src.path(), "docs/keep.md", "x");

        let result = pack(src.path(), out.path()).unwrap();
        let entries = archive::list(&result.har_path).unwrap();
        let paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
        assert!(!paths.contains(&"package/build/gen.txt"));
        assert!(!paths.contains(&"package/src/bundle.js.map"));
        assert!(!paths.contains(&"package/docs/a.md"));
        assert!(paths.contains(&"package/docs/keep.md"), "negation must re-include");
    }

    /// Symlinks are resolved to real files in the package; cyclic and broken
    /// symlinks are skipped without hanging or failing.
    #[cfg(unix)]
    #[test]
    fn pack_resolves_symlinks_to_real_files() {
        use std::os::unix::fs::symlink;
        let src = TempDir::new().unwrap();
        write(&src.path(), "oh-package.json5", "{ name: \"pkg.sym\", version: \"1.0.0\" }\n");
        write(&src.path(), "real.txt", "real content\n");
        write(&src.path(), "real_dir/x.txt", "x\n");
        symlink("real.txt", src.path().join("alias.txt")).unwrap();
        symlink("real_dir", src.path().join("alias_dir")).unwrap();
        symlink(".", src.path().join("loop")).unwrap(); // cycle -> skipped
        symlink("missing", src.path().join("broken")).unwrap(); // broken -> skipped

        let out = TempDir::new().unwrap();
        let result = pack(src.path(), out.path()).unwrap();

        // Inspect the tar entry types: no symlink entries may remain.
        let f = File::open(&result.har_path).unwrap();
        let mut ar = tar::Archive::new(flate2::read::GzDecoder::new(f));
        let mut entries: BTreeMap<String, bool> = BTreeMap::new();
        for e in ar.entries().unwrap() {
            let e = e.unwrap();
            entries.insert(
                e.path().unwrap().to_string_lossy().into_owned(),
                e.header().entry_type().is_symlink(),
            );
        }
        assert_eq!(entries.get("package/alias.txt"), Some(&false), "file symlink -> regular file");
        assert_eq!(
            entries.get("package/alias_dir/x.txt"),
            Some(&false),
            "dir symlink -> real files under the symlink path"
        );
        assert!(!entries.keys().any(|p| p.contains("loop")), "cyclic symlink skipped");
        assert!(!entries.keys().any(|p| p.contains("broken")), "broken symlink skipped");
        assert!(!entries.values().any(|s| *s), "no symlink entries in the package");

        // The resolved file carries the target's content (same size).
        let listed = crate::archive::list(&result.har_path).unwrap();
        let alias = listed.iter().find(|e| e.path == "package/alias.txt").unwrap();
        let real = listed.iter().find(|e| e.path == "package/real.txt").unwrap();
        assert_eq!(alias.size, real.size);
    }

    #[test]
    fn pack_invalid_manifest_rejected() {
        let src = TempDir::new().unwrap();
        write(&src.path(), "oh-package.json5", "{ name: \"x\" }\n"); // no version
        let out = TempDir::new().unwrap();
        let err = pack(src.path(), out.path()).unwrap_err();
        assert_eq!(err.code, "VersionEmptyError");
    }
}
