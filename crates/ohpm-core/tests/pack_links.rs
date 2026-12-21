use std::fs;
use std::path::{Path, PathBuf};

use ohpm_core::archive;
use ohpm_core::pack::{pack, Exclusion, LinkPolicy, PackOptions};

fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("demo");
    let out = dir.path().join("output");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("oh-package.json5"),
        "{name:'demo',version:'1.0.0'}",
    )
    .unwrap();
    fs::write(root.join("src/index.ets"), "resource").unwrap();
    fs::create_dir(dir.path().join("demo-other")).unwrap();
    fs::write(dir.path().join("demo-other/fixture"), "external").unwrap();
    (dir, root, out)
}

fn options(policy: LinkPolicy) -> PackOptions {
    let mut options = PackOptions::default();
    options.link_policy = policy;
    options
}

fn link_dir(target: &Path, alias: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, alias).unwrap();
    #[cfg(windows)]
    junction::create(target, alias).unwrap();
}

fn rejected(root: &Path, out: &Path, policy: LinkPolicy, rel: &str, reason: &str) {
    let options = options(policy);
    for error in [
        options.preview(root, out).unwrap_err(),
        options.pack(root, out).unwrap_err(),
    ] {
        assert_eq!(error.code, "PackLinkError");
        assert!(error.message.starts_with(rel), "{error}");
        assert!(error.message.contains(reason), "{error}");
    }
    assert!(!out.exists());
}

#[test]
fn module_policy_dereferences_internal_aliases_and_reject_disallows_them() {
    let (_dir, root, out) = fixture();
    let plan = options(LinkPolicy::Reject).preview(&root, &out).unwrap();
    assert_eq!(plan.entries().len(), 2);
    link_dir(&root.join("src"), &root.join("alias"));
    rejected(&root, &out, LinkPolicy::Reject, "alias", "disabled");
    #[cfg(unix)]
    std::os::unix::fs::symlink("src/index.ets", root.join("copy.ets")).unwrap();

    let options = options(LinkPolicy::WithinModule);
    let plan = options.preview(&root, &out).unwrap();
    let names: Vec<_> = plan.entries().map(str::to_owned).collect();
    let result = plan.write().unwrap();
    let direct = options.pack(&root, &out.join("direct")).unwrap();
    for har in [result.har_path, direct.har_path] {
        let entries: Vec<_> = archive::list(&har)
            .unwrap()
            .into_iter()
            .map(|e| e.path)
            .collect();
        assert_eq!(entries, names);
        assert_eq!(
            archive::read_entry_content(&har, "package/alias/index.ets").unwrap(),
            b"resource"
        );
        #[cfg(unix)]
        assert_eq!(
            archive::read_entry_content(&har, "package/copy.ets").unwrap(),
            b"resource"
        );
    }
}

#[test]
fn module_boundary_is_component_based_and_legacy_entry_still_follows() {
    let (dir, root, out) = fixture();
    link_dir(&dir.path().join("demo-other"), &root.join("src/other"));
    rejected(
        &root,
        &out,
        LinkPolicy::WithinModule,
        "src/other",
        "outside",
    );
    let result = pack(&root, &out).unwrap();
    assert_eq!(
        archive::read_entry_content(&result.har_path, "package/src/other/fixture").unwrap(),
        b"external"
    );
}

#[test]
fn ancestor_cycle_fails_strictly_and_is_skipped_by_default() {
    let (_dir, root, out) = fixture();
    link_dir(&root, &root.join("src/parent"));
    rejected(&root, &out, LinkPolicy::WithinModule, "src/parent", "cycle");
    let plan = PackOptions::default().preview(&root, &out).unwrap();
    assert_eq!(plan.excluded()["src/parent"], Exclusion::Cycle);
    assert_eq!(plan.write().unwrap().entry_count, 2);
}

#[cfg(unix)]
#[test]
fn strict_policies_check_files_including_manifest_and_ignore_before_reading() {
    for (name, target, reason) in [
        ("src/broken", "missing", "broken"),
        ("src/self", "self", "cycle"),
        ("src/file", "../../demo-other/fixture", "outside"),
        ("oh-package.json5", "../demo-other/fixture", "outside"),
        (".ohpmignore", "../demo-other/fixture", "outside"),
    ] {
        let (_dir, root, out) = fixture();
        let file = root.join(name);
        if file.exists() {
            fs::remove_file(&file).unwrap();
        }
        std::os::unix::fs::symlink(target, &file).unwrap();
        rejected(&root, &out, LinkPolicy::Reject, name, "disabled");
        rejected(&root, &out, LinkPolicy::WithinModule, name, reason);
        if matches!(reason, "broken" | "cycle") {
            let plan = PackOptions::default().preview(&root, &out).unwrap();
            assert_eq!(plan.excluded()[name], Exclusion::BrokenLink);
        }
    }
}

#[test]
fn retargeting_after_review_preserves_previous_output() {
    let (dir, root, out) = fixture();
    let link = root.join("alias");
    link_dir(&root.join("src"), &link);
    let plan = options(LinkPolicy::WithinModule)
        .preview(&root, &out)
        .unwrap();
    let har = plan.har_path().to_owned();
    fs::create_dir(&out).unwrap();
    fs::write(&har, b"previous").unwrap();
    #[cfg(unix)]
    fs::remove_file(&link).unwrap();
    #[cfg(windows)]
    fs::remove_dir(&link).unwrap();
    link_dir(&dir.path().join("demo-other"), &link);
    let error = plan.write().unwrap_err();
    assert_eq!(error.code, "PackPlanStale");
    assert!(error.message.contains("alias") && error.message.contains("outside"));
    assert_eq!(fs::read(har).unwrap(), b"previous");
    assert_eq!(fs::read_dir(out).unwrap().count(), 1);
}
