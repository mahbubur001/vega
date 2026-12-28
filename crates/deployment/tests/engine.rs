//! Engine behaviour end to end against "Local or mounted folder" servers (no Docker needed).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use deployment::config::{AutoUpload, ConfigStore, Mapping, OverwriteCheck, Server, ServerType};
use deployment::credentials::Credentials;
use deployment::engine::{Engine, PasteProgress};
use deployment::prompt::*;
use deployment::queue::TaskStatus;
use deployment::sync::{CompareMode, SyncAction, SyncState};

fn isolate() {
    static HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    let home = HOME.get_or_init(|| tempfile::tempdir().unwrap());
    deployment::dirs::set_home(home.path().to_path_buf());
}

#[derive(Default)]
struct Scripted {
    conflict: Mutex<Vec<ConflictDecision>>,
    confirm: Mutex<bool>,
    log: Mutex<Vec<String>>,
}

#[async_trait]
impl Prompter for Scripted {
    async fn secret(&self, _: &SecretRequest) -> Option<SecretAnswer> {
        None
    }
    async fn host_key(&self, _: &HostKeyQuestion) -> HostKeyAnswer {
        HostKeyAnswer::Reject
    }
    async fn certificate(&self, _: &str, _: &str, _: &str) -> CertAnswer {
        CertAnswer::Reject
    }
    async fn keyboard_interactive(
        &self,
        _: &str,
        _: &str,
        _: &[(String, bool)],
    ) -> Option<Vec<String>> {
        None
    }
    async fn conflict(&self, q: &ConflictQuestion, allow_compare: bool) -> ConflictDecision {
        self.log.lock().unwrap().push(format!(
            "conflict {} compare={allow_compare}",
            q.remote_path
        ));
        let mut c = self.conflict.lock().unwrap();
        if c.is_empty() {
            ConflictDecision::Skip
        } else {
            c.remove(0)
        }
    }
    async fn confirm(&self, title: &str, _: &str, _: &str) -> bool {
        self.log.lock().unwrap().push(format!("confirm {title}"));
        *self.confirm.lock().unwrap()
    }
    async fn show_diff(&self, left: &Path, right: &Path, _: &str) {
        self.log
            .lock()
            .unwrap()
            .push(format!("diff {} {}", left.display(), right.display()));
    }
    fn notify(&self, _: Level, message: &str) {
        self.log.lock().unwrap().push(format!("notify {message}"));
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    project: PathBuf,
    remote: PathBuf,
    engine: Arc<Engine>,
    prompts: Arc<Scripted>,
}

fn slash(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    if s.starts_with('/') {
        s
    } else {
        format!("/{s}")
    }
}

fn fixture(configure: impl FnOnce(&mut ConfigStore, &Path)) -> Fixture {
    isolate();
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    let remote = dir.path().join("server");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&remote).unwrap();
    let mut store = ConfigStore::load_with(&project, dir.path().join("servers.json"));
    let mut s = Server::new("local", "Local", ServerType::Local);
    s.root_path = slash(&remote);
    s.web_url = "https://example.com".into();
    s.mappings = vec![Mapping {
        local: "".into(),
        remote: "/www".into(),
        web: "/".into(),
    }];
    store.upsert_server(s, false).unwrap();
    store.set_default_server(Some("local")).unwrap();
    configure(&mut store, &remote);
    let prompts = Arc::new(Scripted::default());
    let engine = Engine::with_parts(
        &project,
        prompts.clone(),
        Arc::new(Credentials::memory()),
        store,
    );
    Fixture {
        _dir: dir,
        project,
        remote,
        engine,
        prompts,
    }
}

fn write(p: &Path, text: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn bump_mtime(p: &Path, secs: i64) {
    let modified =
        std::time::UNIX_EPOCH + std::time::Duration::from_secs((1_700_000_000 + secs) as u64);
    std::fs::set_times(p, std::fs::FileTimes::new().set_modified(modified)).unwrap();
}

#[tokio::test]
async fn upload_download_and_web_url() {
    let f = fixture(|_, _| {});
    let file = f.project.join("src/app.php");
    write(&file, "<?php echo 1;");
    let s = f
        .engine
        .upload(None, &[f.project.join("src")], true)
        .await
        .unwrap();
    assert_eq!(s.transferred, 1, "{s:?}");
    assert_eq!(
        std::fs::read_to_string(f.remote.join("www/src/app.php")).unwrap(),
        "<?php echo 1;"
    );
    assert_eq!(
        f.engine.web_url(None, &file).unwrap(),
        "https://example.com/src/app.php"
    );

    // Folder upload again: unchanged file is skipped (overwrite up-to-date files is off).
    let s = f
        .engine
        .upload(None, &[f.project.join("src")], true)
        .await
        .unwrap();
    assert_eq!((s.transferred, s.skipped), (0, 1));

    // Download brings back a server-side change.
    write(&f.remote.join("www/src/app.php"), "<?php echo 2;");
    *f.prompts.confirm.lock().unwrap() = true;
    let s = f
        .engine
        .download(None, std::slice::from_ref(&file))
        .await
        .unwrap();
    assert_eq!(s.transferred, 1);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "<?php echo 2;");
    assert!(
        f.engine.is_own_write(&file),
        "auto-upload must not echo the download back"
    );
}

#[tokio::test]
async fn auto_upload_modes_and_conflicts() {
    let f = fixture(|store, _| {
        let mut o = store.options().clone();
        o.auto_upload = AutoUpload::OnExplicitSave;
        o.warn_on_newer_remote = OverwriteCheck::TimestampAndSize;
        store.set_options(o).unwrap();
    });
    let file = f.project.join("index.php");
    write(&file, "v1");
    f.engine.on_saved(&file, false).await; // auto-save: ignored in onExplicitSave mode
    assert!(!f.remote.join("www/index.php").exists());
    f.engine.on_saved(&file, true).await;
    assert_eq!(
        std::fs::read_to_string(f.remote.join("www/index.php")).unwrap(),
        "v1"
    );

    // Someone changes the server copy; the next save warns. Compare, then Skip.
    let remote_file = f.remote.join("www/index.php");
    write(&remote_file, "server edit");
    bump_mtime(&remote_file, 100);
    write(&file, "v2");
    f.prompts
        .conflict
        .lock()
        .unwrap()
        .extend([ConflictDecision::Compare, ConflictDecision::Skip]);
    f.engine.on_saved(&file, true).await;
    assert_eq!(
        std::fs::read_to_string(&remote_file).unwrap(),
        "server edit"
    );
    let log = f.prompts.log.lock().unwrap().clone();
    assert!(log.iter().any(|l| l.starts_with("diff ")), "{log:?}");
    assert!(
        log.iter().any(|l| l.ends_with("compare=false")),
        "asked again without Compare: {log:?}"
    );

    // Overwrite wins.
    f.prompts
        .conflict
        .lock()
        .unwrap()
        .push(ConflictDecision::Overwrite);
    f.engine.on_saved(&file, true).await;
    assert_eq!(std::fs::read_to_string(&remote_file).unwrap(), "v2");
}

#[tokio::test]
async fn temp_file_upload_permissions_and_groups() {
    let f = fixture(|store, remote| {
        let mut o = store.options().clone();
        o.use_temp_file = true;
        o.file_permissions = "640".into();
        store.set_options(o).unwrap();
        let mut b = Server::new("mirror", "Mirror", ServerType::Local);
        b.root_path = slash(&remote.join("mirror"));
        b.mappings = vec![Mapping {
            local: "".into(),
            remote: "/".into(),
            web: "/".into(),
        }];
        store.upsert_server(b, false).unwrap();
        let mut g = Server::new("both", "Both", ServerType::Group);
        g.members = vec!["local".into(), "mirror".into()];
        store.upsert_server(g, false).unwrap();
    });
    std::fs::create_dir_all(f.remote.join("mirror")).unwrap();
    let file = f.project.join("a.txt");
    write(&file, "hello");
    let s = f
        .engine
        .upload(Some("both"), std::slice::from_ref(&file), true)
        .await
        .unwrap();
    assert_eq!(s.transferred, 2, "{s:?}");
    assert!(f.remote.join("www/a.txt").exists());
    assert!(f.remote.join("mirror/a.txt").exists());
    assert!(
        !f.remote.join("www/.a.txt.iremote-upload").exists(),
        "temp file renamed into place"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(f.remote.join("www/a.txt"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o640);
    }
}

#[tokio::test]
async fn sync_compare_and_execute() {
    let f = fixture(|_, _| {});
    write(&f.project.join("only-local.txt"), "l");
    write(&f.remote.join("www/only-remote.txt"), "r");
    write(&f.project.join("both.txt"), "same");
    f.engine
        .upload(None, &[f.project.join("both.txt")], true)
        .await
        .unwrap();
    let (server, items) = f
        .engine
        .sync_compare(None, &[], CompareMode::Smart)
        .await
        .unwrap();
    let state = |name: &str| {
        items
            .iter()
            .find(|i| i.rel_path == name)
            .map(|i| (i.state, i.action))
    };
    assert_eq!(
        state("only-local.txt"),
        Some((SyncState::LocalOnly, SyncAction::Upload))
    );
    assert_eq!(
        state("only-remote.txt"),
        Some((SyncState::RemoteOnly, SyncAction::Download))
    );
    assert_eq!(state("both.txt"), Some((SyncState::Same, SyncAction::Skip)));
    let s = f.engine.sync_execute(&server, &items).await.unwrap();
    assert_eq!(s.transferred, 2, "{s:?}");
    assert!(f.remote.join("www/only-local.txt").exists());
    assert!(f.project.join("only-remote.txt").exists());
    let (_, again) = f
        .engine
        .sync_compare(None, &[], CompareMode::Content)
        .await
        .unwrap();
    assert!(
        again.iter().all(|i| i.state == SyncState::Same),
        "{again:#?}"
    );
}

#[tokio::test]
async fn remote_host_operations_and_editing() {
    let f = fixture(|_, _| {});
    write(&f.remote.join("www/dir/x.txt"), "x");
    let root = slash(&f.remote.join("www"));
    let items = f.engine.remote_list("local", &root).await.unwrap();
    assert_eq!(items[0].name, "dir");
    assert!(items[0].stat.is_dir());
    assert_eq!(
        items[0].local.as_deref(),
        Some(f.project.join("dir").as_path())
    );

    let x = format!("{root}/dir/x.txt");
    let edit = f.engine.remote_open("local", &x, true).await.unwrap();
    assert_eq!(std::fs::read_to_string(&edit).unwrap(), "x");
    assert!(f.engine.remote_edit(&edit).is_some());
    write(&edit, "edited remotely");
    f.engine.on_saved(&edit, true).await;
    assert_eq!(
        std::fs::read_to_string(f.remote.join("www/dir/x.txt")).unwrap(),
        "edited remotely"
    );

    f.engine
        .remote_rename("local", &x, &format!("{root}/dir/y.txt"))
        .await
        .unwrap();
    assert!(f.remote.join("www/dir/y.txt").exists());
    *f.prompts.confirm.lock().unwrap() = true;
    f.engine
        .remote_delete("local", &[format!("{root}/dir")])
        .await
        .unwrap();
    assert!(!f.remote.join("www/dir").exists());
}

#[tokio::test]
async fn remote_host_copy_chmod_and_exclude() {
    let f = fixture(|_, _| {});
    write(&f.remote.join("www/dir/a.txt"), "a");
    std::fs::create_dir_all(f.remote.join("www/dir/empty")).unwrap();
    let root = slash(&f.remote.join("www"));

    let summary = f
        .engine
        .remote_copy(
            "local",
            &[
                (format!("{root}/dir"), format!("{root}/dir copy")),
                (format!("{root}/dir/a.txt"), format!("{root}/b.txt")),
            ],
        )
        .await
        .unwrap();
    assert!(summary.failed.is_empty());
    assert_eq!(
        std::fs::read_to_string(f.remote.join("www/dir copy/a.txt")).unwrap(),
        "a"
    );
    assert!(f.remote.join("www/dir copy/empty").is_dir());
    assert_eq!(
        std::fs::read_to_string(f.remote.join("www/b.txt")).unwrap(),
        "a"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        f.engine
            .remote_chmod("local", &format!("{root}/b.txt"), 0o600, false)
            .await
            .unwrap();
        let mode = std::fs::metadata(f.remote.join("www/b.txt"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);

        f.engine
            .remote_chmod_tree(
                "local",
                &format!("{root}/dir copy"),
                Some(0o640),
                Some(0o750),
            )
            .await
            .unwrap();
        let mode_of = |p: &str| {
            std::fs::metadata(f.remote.join(p))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode_of("www/dir copy"), 0o750);
        assert_eq!(mode_of("www/dir copy/empty"), 0o750);
        assert_eq!(mode_of("www/dir copy/a.txt"), 0o640);
    }

    let dir = format!("{root}/dir");
    f.engine.exclude_remote("local", &dir, true).unwrap();
    let excluded = |items: Vec<deployment::engine::RemoteItem>| {
        items
            .into_iter()
            .find(|item| item.path == dir)
            .unwrap()
            .excluded
    };
    assert!(excluded(
        f.engine.remote_list("local", &root).await.unwrap()
    ));
    f.engine.exclude_remote("local", &dir, false).unwrap();
    assert!(!excluded(
        f.engine.remote_list("local", &root).await.unwrap()
    ));
}

#[tokio::test]
async fn notices_files_changed_on_the_server_since_the_last_transfer() {
    let f = fixture(|_, _| {});
    let local = f.project.join("page.php");
    write(&local, "v1");
    // Never transferred: not checked.
    assert!(!f.engine.deployed_copy_changed(&local).await.unwrap());

    f.engine
        .upload(None, std::slice::from_ref(&local), true)
        .await
        .unwrap();
    assert!(!f.engine.deployed_copy_changed(&local).await.unwrap());

    let remote = f.remote.join("www/page.php");
    write(&remote, "changed on the server");
    bump_mtime(&remote, 500);
    assert!(f.engine.deployed_copy_changed(&local).await.unwrap());
}

#[tokio::test]
async fn pastes_folders_between_the_server_and_any_local_folder() {
    let f = fixture(|_, _| {});
    write(&f.remote.join("www/api/v1/users.php"), "users");
    write(&f.remote.join("www/api/index.php"), "index");
    std::fs::create_dir_all(f.remote.join("www/api/empty")).unwrap();
    let root = slash(&f.remote.join("www"));
    let outside = f._dir.path().join("elsewhere");
    std::fs::create_dir_all(&outside).unwrap();

    let progress = PasteProgress::new();
    let summary = f
        .engine
        .remote_download_to(
            "local",
            &[(format!("{root}/api"), outside.join("api"))],
            false,
            &progress,
        )
        .await
        .unwrap();
    assert!(summary.failed.is_empty(), "{:?}", summary.failed);
    let state = progress.state();
    assert_eq!(
        (state.files, state.done, state.bytes, state.done_bytes),
        (2, 2, 10, 10)
    );
    assert!(state.finished && !state.listing && !state.cancelled);
    assert_eq!(state.task_ids.len(), 2);
    assert_eq!(
        std::fs::read_to_string(outside.join("api/v1/users.php")).unwrap(),
        "users"
    );
    assert_eq!(
        std::fs::read_to_string(outside.join("api/index.php")).unwrap(),
        "index"
    );
    assert!(outside.join("api/empty").is_dir());
    assert!(f.remote.join("www/api").is_dir());

    let summary = f
        .engine
        .remote_upload_to(
            "local",
            &[(outside.join("api"), format!("{root}/api copy"))],
            true,
            &PasteProgress::new(),
        )
        .await
        .unwrap();
    assert!(summary.failed.is_empty(), "{:?}", summary.failed);
    assert_eq!(
        std::fs::read_to_string(f.remote.join("www/api copy/v1/users.php")).unwrap(),
        "users"
    );
    assert!(f.remote.join("www/api copy/empty").is_dir());
    assert!(
        !outside.join("api").exists(),
        "a move deletes the local folder"
    );

    let summary = f
        .engine
        .remote_download_to(
            "local",
            &[(format!("{root}/api copy"), outside.join("moved"))],
            true,
            &PasteProgress::new(),
        )
        .await
        .unwrap();
    assert!(summary.failed.is_empty(), "{:?}", summary.failed);
    assert!(outside.join("moved/v1/users.php").is_file());
    assert!(
        !f.remote.join("www/api copy").exists(),
        "a move deletes the server folder"
    );
}

#[tokio::test]
async fn a_failed_file_of_a_paste_is_retried_to_where_it_was_pasted() {
    let f = fixture(|_, _| {});
    write(&f.remote.join("www/a.php"), "new");
    let source = slash(&f.remote.join("www/a.php"));
    let outside = f._dir.path().join("elsewhere");
    // A file where the folder should be.
    std::fs::write(&outside, "").unwrap();
    let copies = [(source, outside.join("a.php"))];
    let summary = f
        .engine
        .remote_download_to("local", &copies, false, &PasteProgress::new())
        .await
        .unwrap();
    assert_eq!(summary.failed.len(), 1);
    let failed = f.engine.queue.tasks().remove(0);
    assert_eq!(failed.status, TaskStatus::Failed);

    std::fs::remove_file(&outside).unwrap();
    f.engine.retry(&failed).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(outside.join("a.php")).unwrap(),
        "new"
    );
    let tasks = f.engine.queue.tasks();
    assert_eq!(tasks.len(), 1, "the failed task is gone");
    assert_eq!(tasks[0].status, TaskStatus::Done);
}

#[tokio::test]
async fn a_cancelled_paste_stops_and_never_moves() {
    let f = fixture(|_, _| {});
    for i in 0..20 {
        write(&f.remote.join(format!("www/many/{i}.txt")), "x");
    }
    let root = slash(&f.remote.join("www"));
    let outside = f._dir.path().join("elsewhere");
    let progress = PasteProgress::new();
    f.engine.cancel_paste(&progress);
    let summary = f
        .engine
        .remote_download_to(
            "local",
            &[(format!("{root}/many"), outside.join("many"))],
            true,
            &progress,
        )
        .await
        .unwrap();
    let state = progress.state();
    assert!(state.finished && state.cancelled);
    assert_eq!(state.done, 0);
    assert!(summary.failed.is_empty());
    assert!(
        f.remote.join("www/many/0.txt").exists(),
        "a cancelled move keeps the source"
    );
}

#[tokio::test]
async fn reloading_the_config_tells_watchers() {
    let f = fixture(|_, _| {});
    let mut changes = f.engine.watch_config();
    assert!(!changes.has_changed().unwrap());
    f.engine.reload_config();
    assert!(changes.has_changed().unwrap());
    changes.mark_unchanged();
    f.engine.reload_config();
    assert!(changes.has_changed().unwrap());
}

#[tokio::test]
async fn remote_host_starts_at_the_root_path_not_the_mapping() {
    let f = fixture(|_, _| {});
    // The fixture maps the project to "/www" under the root path.
    assert_eq!(
        f.engine.remote_start("local").unwrap(),
        deployment::mapper::norm_remote(&slash(&f.remote))
    );
}

/// "After commit, upload changed files to": the files the commit touched go up; others don't.
#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "a test may wait for git")]
async fn uploads_the_files_a_commit_changed() {
    let f = fixture(|_, _| {});
    let git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(&f.project)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    };
    write(&f.project.join("src/a.php"), "a1");
    write(&f.project.join("src/b.php"), "b1");
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "first"]);
    write(&f.project.join("src/a.php"), "a2");
    write(&f.project.join("src/b.php"), "b2 (not committed)");
    git(&["add", "src/a.php"]);
    git(&["commit", "-qm", "second"]);

    let s = f.engine.upload_commit(Some("local"), "HEAD").await.unwrap();
    assert_eq!(s.transferred, 1, "{s:?}");
    assert_eq!(
        std::fs::read_to_string(f.remote.join("www/src/a.php")).unwrap(),
        "a2"
    );
    assert!(!f.remote.join("www/src/b.php").exists());
}
