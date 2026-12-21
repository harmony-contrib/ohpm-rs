use super::*;
use ohpm_core::install::{
    InstallChanges, InstallControl, InstallEvent, InstallStage, InstallStatus,
};
use InstallStage::*;

#[derive(Clone, Default)]
struct Events(Arc<Mutex<Vec<InstallEvent>>>);

impl Events {
    fn observe(&self, stop: Option<InstallStage>) -> InstallControl {
        let events = self.clone();
        let control = InstallControl::default();
        let cancel = control.clone();
        control.with_listener(move |event| {
            events.0.lock().unwrap().push(event);
            if matches!(event, InstallEvent::Stage { stage, .. } if Some(stage) == stop) {
                cancel.cancel();
            }
        })
    }

    fn check(&self, expected: InstallStatus, stages: &[InstallStage]) -> InstallChanges {
        let mut events = self.0.lock().unwrap();
        assert!(!format!("{events:?}").contains("mock-token"));
        let Some(InstallEvent::Finished { status, changes }) = events.pop() else {
            panic!("missing terminal event");
        };
        assert_eq!(status, expected);
        let mut seen = Vec::new();
        for event in events.drain(..) {
            let InstallEvent::Stage {
                stage,
                completed,
                total,
            } = event
            else {
                panic!("extra terminal event");
            };
            if stage == Linking {
                assert_eq!(total, Some(1));
                assert!(completed <= 1);
            } else {
                assert_eq!((completed, total), (0, None));
            }
            seen.push(stage);
        }
        assert_eq!(seen, stages);
        changes
    }
}

// Acquire the suite's process-wide environment lock outside the async runtime.
fn isolated(test: impl std::future::Future<Output = ()>) {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _env = EnvGuard::new();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(test);
}

#[test]
fn cancel_before_verification_stops_queue_and_allows_retry() {
    isolated(async {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (registry, _) = sample_registry(work.path());
        let (addr, _, capture) = spawn_mock(registry).await;
        let prefix = work.path().join("entry");
        write_manifest(&prefix, r#"{ "@ohos/foo": "^1.2.0" }"#, "{}");
        let mut cfg = load_config(home.path(), &addr, &home.path().join("cache"));
        cfg.set_cli("enable_cross_process_lock", "true");
        cfg.set_cli(
            &ohpm_core::registry::auth::read_token_key(&addr),
            "mock-token",
        );
        let client = RegistryClient::from_config(&cfg).unwrap();
        let opts = InstallOptions {
            max_concurrent: Some(1),
            ..Default::default()
        };
        let events = Events::default();
        let error = events
            .observe(Some(Verifying))
            .install(&client, &cfg, &prefix, &[], &opts)
            .await
            .unwrap_err();
        assert_eq!(error.code, "InstallCancelled");
        assert_eq!(capture.lock().unwrap().tarball_gets.len(), 1);
        assert_eq!(
            events.check(InstallStatus::Cancelled, &[Resolving, Fetching, Verifying]),
            InstallChanges::default()
        );
        assert!(!prefix.join("oh-lock.lock").exists());
        assert!(!prefix.join("oh-package-lock.json5").exists());
        assert!(!prefix.join("oh_modules").exists());

        let outcome = events
            .observe(None)
            .install(&client, &cfg, &prefix, &[], &opts)
            .await
            .unwrap();
        assert_eq!(outcome.installed, 2);
        let changes = events.check(
            InstallStatus::Completed,
            &[
                Resolving, Fetching, Verifying, Fetching, Verifying, Linking, Linking, Persisting,
            ],
        );
        assert_eq!(changes.cache_entries_saved, 2);
        assert_eq!(changes.packages_installed, 2);
        assert_eq!(changes.modules_linked, 1);
        assert!(changes.record_written);
        assert_eq!(changes.lockfiles_written, 1);
        assert!(!prefix.join("oh-lock.lock").exists());
    });
}

#[test]
fn local_artifact_cancellation_reports_partial_changes_and_lifecycle() {
    isolated(async {
        let work = tempfile::tempdir().unwrap();
        let prefix = work.path().join("entry");
        let har = build_har(work.path(), "mylib", "1.0.0", &BTreeMap::new());
        std::fs::write(work.path().join("local.har"), har).unwrap();
        write_manifest(&prefix, r#"{ "mylib": "file:../local.har" }"#, "{}");
        let cfg = load_config(
            work.path(),
            "http://127.0.0.1:1/",
            &work.path().join("cache"),
        );
        let client = RegistryClient::from_config(&cfg).unwrap();
        let opts = InstallOptions::default();
        let events = Events::default();
        let err = events
            .observe(Some(Persisting))
            .install(&client, &cfg, &prefix, &[], &opts)
            .await
            .unwrap_err();
        assert_eq!(err.code, "InstallCancelled");
        let stages = &[Resolving, Fetching, Verifying, Linking, Linking, Persisting];
        let changes = events.check(InstallStatus::Cancelled, stages);
        assert_eq!(changes.packages_installed, 1);
        assert_eq!(changes.modules_linked, 1);
        assert!(prefix.join("oh_modules/mylib/oh-package.json5").is_file());
        assert!(!changes.record_written);
        assert!(!prefix.join("oh-package-lock.json5").exists());
        assert!(!prefix.join("oh_modules/.ohpm/lock.json5").exists());

        events
            .observe(None)
            .update(&client, &cfg, &prefix, &[], &opts)
            .await
            .unwrap();
        events.check(InstallStatus::Completed, stages);
        events
            .observe(None)
            .uninstall(&client, &cfg, &prefix, &["mylib".into()], &opts)
            .await
            .unwrap();
        let changes = events.check(
            InstallStatus::Completed,
            &[Resolving, Linking, Linking, Persisting],
        );
        assert_eq!(changes.manifests_written, 1);
        assert!(!prefix.join("oh_modules/mylib").exists());

        let control = events.observe(None);
        assert!(control
            .uninstall(&client, &cfg, &prefix, &[], &opts)
            .await
            .is_err());
        events.check(InstallStatus::Failed, &[]);
        control.cancel();
        assert!(control
            .update(&client, &cfg, &prefix, &[], &opts)
            .await
            .is_err());
        assert_eq!(
            events.check(InstallStatus::Cancelled, &[]),
            InstallChanges::default()
        );

        let opts = InstallOptions {
            lockfile_only: true,
            ..opts
        };
        events
            .observe(None)
            .install(&client, &cfg, &prefix, &[], &opts)
            .await
            .unwrap();
        events.check(InstallStatus::Completed, &[Resolving, Persisting]);
    });
}

#[test]
fn cancel_during_registry_wait_releases_lock_without_retry() {
    isolated(async {
        let work = tempfile::tempdir().unwrap();
        let prefix = work.path().join("entry");
        write_manifest(&prefix, r#"{ "first": "1.0.0", "second": "1.0.0" }"#, "{}");
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = format!("http://{}/ohpm/", socket.local_addr().unwrap());
        let mut cfg = load_config(work.path(), &addr, &work.path().join("cache"));
        cfg.set_cli("enable_cross_process_lock", "true");
        let client = RegistryClient::from_config(&cfg).unwrap();
        let opts = InstallOptions {
            max_concurrent: Some(1),
            ..Default::default()
        };
        let events = Events::default();
        let control = events.observe(None);
        let cancel = async {
            let (_held, _) = socket.accept().await.unwrap();
            assert!(prefix.join("oh-lock.lock").exists());
            control.cancel();
        };
        let (_, result) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(cancel, control.install(&client, &cfg, &prefix, &[], &opts))
        })
        .await
        .unwrap();
        assert_eq!(result.unwrap_err().code, "InstallCancelled");
        assert!(!prefix.join("oh-lock.lock").exists());
        events.check(InstallStatus::Cancelled, &[Resolving]);
    });
}
