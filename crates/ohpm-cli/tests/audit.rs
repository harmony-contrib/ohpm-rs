//! Exercise the public core API and the CLI against the same offline fixtures.
use std::fs;
use std::path::Path;
use std::process::Command;

use ohpm_core::audit::{AuditReport, AuditStatus};
use serde_json::{json, Value};

const MANIFEST: &str = "{name:'app',version:'1.0.0',dependencies:{'@scope/a':'^1.0.0'}}";
const LOCK: &str = r#"{
    lockfileVersion: 3,
    specifiers: {'@scope/a@^1.0.0': '@scope/a@1.2.0', 'b@~2.0.0': 'b@2.0.1'},
    packages: {
        '@scope/a@1.2.0': {name:'@scope/a', version:'1.2.0', dependencies:{b:'~2.0.0'}},
        'b@2.0.1': {name:'b',version:'2.0.1',dependencies:{'@scope/a':'^1.0.0'}},
    },
}"#;
const FEED: &str = r#"{"version":1,"advisories":[
    {"id":"DEMO-1","package":"@scope/a","range":"<1.3.0"},
    {"id":"DEMO-2","package":"b","range":"2.0.1"},
    {"id":"EXCLUDED","package":"b","range":">=2.1.0"}
]}"#;

fn compare(dir: &Path, feed: Option<&Path>, status: AuditStatus) -> Value {
    let report = AuditReport::read(dir, feed);
    assert_eq!(report.status, status, "{report:?}");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ohpm-rs"));
    cmd.arg("audit").arg("--prefix").arg(dir);
    if let Some(feed) = feed {
        cmd.arg("--advisories").arg(feed);
    }
    let output = cmd.output().unwrap();
    assert_eq!(
        output.status.success(),
        status == AuditStatus::NoMatch,
        "{output:?}"
    );
    let actual: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(actual, serde_json::to_value(report).unwrap());
    actual
}

#[test]
fn reads_paths_and_handles_cycles_without_mutating_the_project() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let manifest = root.join("oh-package.json5");
    let lock = root.join("oh-package-lock.json5");
    let feed = root.join("local advisories.json");
    fs::write(&manifest, MANIFEST).unwrap();
    fs::write(&lock, LOCK).unwrap();
    fs::write(&feed, FEED).unwrap();
    let report = compare(root, Some(&feed), AuditStatus::Findings);
    assert_eq!(report["source"], json!(feed));
    assert_eq!(
        report["findings"],
        json!([
            {"advisory_id":"DEMO-1","module":".","package":"@scope/a","version":"1.2.0","path":["@scope/a@1.2.0"]},
            {"advisory_id":"DEMO-2","module":".","package":"b","version":"2.0.1","path":["@scope/a@1.2.0","b@2.0.1"]}
        ])
    );
    assert!(!root.join("oh_modules").exists());
    fs::create_dir(root.join("oh_modules")).unwrap();
    let sentinel = root.join("oh_modules/sentinel");
    fs::write(&sentinel, "untouched").unwrap();
    fs::write(
        &feed,
        r#"{"version":1,"advisories":[{"id":"MISS","package":"b","range":"<2.0.1"}]}"#,
    )
    .unwrap();
    let miss = compare(root, Some(&feed), AuditStatus::NoMatch);
    assert_eq!(miss["findings"], json!([]));
    assert_eq!(fs::read_to_string(sentinel).unwrap(), "untouched");
    assert_eq!(fs::read_dir(root.join("oh_modules")).unwrap().count(), 1);
    assert_eq!(fs::read_to_string(manifest).unwrap(), MANIFEST);
    assert_eq!(fs::read_to_string(lock).unwrap(), LOCK);
}

#[test]
fn incomplete_inputs_never_report_no_match() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let feed = root.join("feed.json");
    fs::write(root.join("oh-package.json5"), MANIFEST).unwrap();
    compare(root, None, AuditStatus::NotConfigured);
    compare(root, Some(&feed), AuditStatus::Unavailable);
    for (data, status) in [
        ("", AuditStatus::NoData),
        (r#"{"version":1,"advisories":[]}"#, AuditStatus::NoData),
        ("{", AuditStatus::Unavailable),
        (r#"{"version":2,"advisories":[]}"#, AuditStatus::Unavailable),
        (
            r#"{"version":1,"advisories":[{"id":"BAD","package":"b","range":"invalid"}]}"#,
            AuditStatus::Unavailable,
        ),
    ] {
        fs::write(&feed, data).unwrap();
        let report = compare(root, Some(&feed), status);
        assert!(report["detail"].is_string());
    }
    fs::write(&feed, FEED).unwrap();
    compare(root, Some(&feed), AuditStatus::InvalidGraph);
    for invalid in [
        "{}".to_owned(),
        LOCK.replace("b@~2.0.0", "b@~2.1.0"),
        LOCK.replace("version:'2.0.1'", "version:'2.0.2'"),
    ] {
        fs::write(root.join("oh-package-lock.json5"), invalid).unwrap();
        compare(root, Some(&feed), AuditStatus::InvalidGraph);
    }
    assert!(!root.join("oh_modules").exists());
}

#[test]
fn reports_the_module_for_each_unified_lock_entry_point() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let feed = root.join("feed.json");
    fs::write(&feed, FEED).unwrap();
    fs::write(root.join("oh-package.json5"), "{name:'project'}").unwrap();
    fs::write(
        root.join("build-profile.json5"),
        "{modules:[{name:'entry',srcPath:'./entry'}]}",
    )
    .unwrap();
    fs::create_dir(root.join("entry")).unwrap();
    fs::write(root.join("entry/oh-package.json5"), MANIFEST).unwrap();
    fs::write(
        root.join("oh-package-lock.json5"),
        LOCK.replacen('{', "{meta:{enableUnifiedLockfile:true},", 1),
    )
    .unwrap();
    let report = compare(root, Some(&feed), AuditStatus::Findings);
    assert_eq!(report["findings"][1]["module"], "entry");
}

#[test]
fn accepts_a_generated_workspace_lock_without_installing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let app = root.join("app");
    fs::create_dir(&app).unwrap();
    fs::create_dir(root.join("lib")).unwrap();
    fs::write(
        root.join("ohpm-workspace.yaml"),
        "packages:\n  - 'app'\n  - 'lib'\n",
    )
    .unwrap();
    fs::write(
        app.join("oh-package.json5"),
        "{name:'app', version:'1.0.0',devDependencies:{lib:'workspace:*'}}",
    )
    .unwrap();
    fs::write(
        root.join("lib/oh-package.json5"),
        "{name:'lib',version:'1.0.0'}",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_ohpm-rs"))
        .current_dir(&app)
        .env("OHPM_CACHE", root.join("cache"))
        .env("OHPM_REGISTRY", "http://127.0.0.1:9/")
        .args(["install", "--lockfile-only"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let feed = root.join("feed.json");
    fs::write(
        &feed,
        r#"{"version":1,"advisories":[{"id":"DEMO","package":"lib","range":"^1"}]}"#,
    )
    .unwrap();
    let report = compare(&app, Some(&feed), AuditStatus::Findings);
    assert_eq!(report["findings"][0]["version"], "1.0.0");
    assert!(!app.join("oh_modules").exists());
}
