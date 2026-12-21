use std::fs;

use ohpm_core::archive;
use ohpm_core::pack::{Exclusion, PackOptions};
use tempfile::TempDir;

fn fixture() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("oh-package.json5"),
        "{name:'demo',version:'1.0.0'}",
    )
    .unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/resource.txt"), "original").unwrap();
    dir
}

fn options() -> PackOptions {
    let mut opts = PackOptions::default();
    opts.exclude_local_config = true;
    opts.exclude_credentials = true;
    opts.exclude_output_dir = true;
    opts
}

#[test]
fn reviewed_entries_are_the_archive_entries() {
    let src = fixture();
    let root = src.path();
    let output = root.join("dist");
    fs::create_dir(&output).unwrap();
    fs::write(
        root.join(".ohpmignore"),
        "*.txt\n!src/resource.txt\n!.ohpmrc",
    )
    .unwrap();
    for name in [
        ".ohpmrc",
        "src/.env.dev",
        "src/signing.p12",
        "src/notes.txt",
        "dist/old.ets",
        "src/logo.png",
    ] {
        fs::write(root.join(name), "fixture").unwrap();
    }
    let plan = options().preview(root, &output).unwrap();
    assert!(!plan.har_path().exists());
    for (path, reason) in [
        (".ohpmrc", Exclusion::LocalConfig),
        ("src/.env.dev", Exclusion::LocalConfig),
        ("src/signing.p12", Exclusion::Credentials),
        ("src/notes.txt", Exclusion::IgnoreFile),
        ("dist", Exclusion::OutputDirectory),
        (".ohpmignore", Exclusion::BuiltIn),
    ] {
        assert_eq!(plan.excluded()[path], reason);
    }
    let names: Vec<_> = plan.entries().map(str::to_owned).collect();
    assert_eq!(
        names,
        [
            "package/oh-package.json5",
            "package/src/logo.png",
            "package/src/resource.txt"
        ]
    );
    let outcome = plan.write().unwrap();
    assert_eq!(
        archive::list(&outcome.har_path)
            .unwrap()
            .into_iter()
            .map(|entry| entry.path)
            .collect::<Vec<_>>(),
        names
    );
    let legacy = PackOptions::default().preview(root, &output).unwrap();
    assert!(legacy.entries().any(|name| name == "package/.ohpmrc"));
}

#[test]
fn preview_never_creates_the_destination_and_stale_inputs_fail_before_write() {
    for change in ["content", "add", "remove", "rules", "manifest"] {
        let src = fixture();
        let root = src.path();
        let out = root.join("new/output");
        let plan = options().preview(root, &out).unwrap();
        assert!(!root.join("new").exists());
        let file = root.join("src/resource.txt");
        match change {
            "content" => fs::write(file, "modified").unwrap(),
            "add" => fs::write(root.join("other"), "").unwrap(),
            "remove" => fs::remove_file(file).unwrap(),
            "rules" => fs::write(root.join(".ohpmignore"), "# changed").unwrap(),
            _ => fs::write(root.join("oh-package.json5"), "{").unwrap(),
        }
        assert_eq!(plan.write().unwrap_err().code, "PackPlanStale");
        assert!(!root.join("new").exists());
    }
}

#[cfg(unix)]
#[test]
fn exclusions_apply_to_the_target_of_an_alias() {
    let src = fixture();
    let root = src.path();
    fs::write(root.join(".npmrc"), "fixture").unwrap();
    std::os::unix::fs::symlink(".npmrc", root.join("alias")).unwrap();
    let plan = options().preview(root, root).unwrap();
    assert_eq!(plan.excluded()["alias"], Exclusion::LocalConfig);
    assert!(plan
        .entries()
        .any(|name| name == "package/src/resource.txt"));
}
