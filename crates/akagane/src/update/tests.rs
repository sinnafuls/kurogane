use std::{
    cell::Cell,
    fs, io,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};

use futures_util::stream;
use kurogane_proto::v1::{Build, DownloadPart, download_part::Part};
use sha2::{Digest, Sha256};
use tonic::Status;

use super::{
    MAX_BYTES, Service, Unit, beside, forget_welcome, lock, receive, recover, replace, sha256_of,
    unit, welcome_line, welcomed,
};

const OLD: &str = "#!/bin/sh\necho akagane 0.1.0\n";
const NEW: &str = "#!/bin/sh\necho akagane 0.2.0\n";
const SOON: Duration = Duration::from_millis(100);

/// A node with its daemon installed.
struct Rig {
    _temp: tempfile::TempDir,
    program: PathBuf,
    data: PathBuf,
}

impl Rig {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("directory");
        let program = temp.path().join("akagane");
        fs::write(&program, OLD).expect("written");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("chmod");
        let data = temp.path().join("data");
        fs::create_dir(&data).expect("mkdir");
        Self {
            program,
            data,
            _temp: temp,
        }
    }

    fn holds(&self, content: &str) {
        assert_eq!(fs::read_to_string(&self.program).expect("there"), content);
        assert!(!beside(&self.program, ".new").exists(), "a .new is left");
        assert!(!beside(&self.program, ".old").exists(), "a .old is left");
    }

    /// The service: a restart starts whatever the program is then, and it is welcomed if
    /// it is `welcome`.
    fn service(&self, welcome: &'static str) -> Fake<'_> {
        Fake {
            rig: self,
            welcome,
            process: Cell::new(100),
            restarts: Cell::new(0),
        }
    }
}

struct Fake<'a> {
    rig: &'a Rig,
    welcome: &'static str,
    process: Cell<u32>,
    restarts: Cell<u32>,
}

impl Service for Fake<'_> {
    async fn restart(&self) -> anyhow::Result<()> {
        // The exchange of the programs never leaves the path empty.
        let running = fs::read_to_string(&self.rig.program).expect("a program");
        self.restarts.set(self.restarts.get() + 1);
        self.process.set(self.process.get() + 1);
        if running == self.welcome {
            let build = Sha256::digest(running.as_bytes());
            let line = welcome_line(&build, self.process.get());
            fs::write(self.rig.data.join(super::WELCOMED), line).expect("written");
        }
        Ok(())
    }

    async fn process(&self) -> Option<u32> {
        Some(self.process.get())
    }
}

fn part(part: Part) -> Result<DownloadPart, Status> {
    Ok(DownloadPart { part: Some(part) })
}

/// What a panel sends that announces `content` and then sends `data`.
fn sent(
    size: u64,
    content: &str,
    data: &[&str],
) -> impl futures_util::Stream<Item = Result<DownloadPart, Status>> + Unpin + use<> {
    let build = Build {
        size,
        sha256: Sha256::digest(content.as_bytes()).to_vec(),
    };
    let data = data
        .iter()
        .map(|data| part(Part::Data(data.as_bytes().to_vec())));
    stream::iter(
        std::iter::once(part(Part::Build(build)))
            .chain(data)
            .collect::<Vec<_>>(),
    )
}

fn whole(
    content: &str,
) -> impl futures_util::Stream<Item = Result<DownloadPart, Status>> + Unpin + use<> {
    let (first, rest) = content.split_at(content.len() / 2);
    let pieces = [first, rest];
    sent(content.len() as u64, content, &pieces)
}

async fn refused(
    rig: &Rig,
    parts: impl futures_util::Stream<Item = Result<DownloadPart, Status>> + Unpin,
) -> String {
    let error = receive(parts, &rig.program).await.expect_err("refused");
    rig.holds(OLD);
    format!("{error:#}")
}

#[tokio::test]
async fn only_what_was_announced_is_taken() {
    let rig = Rig::new();
    let size = NEW.len() as u64;
    let wrong = NEW.replace("0.2.0", "6.6.6");
    let error = refused(&rig, sent(size, NEW, &[&wrong])).await;
    assert!(error.contains("SHA-256"), "{error}");
    let error = refused(&rig, sent(size, NEW, &[&NEW[..5]])).await;
    assert!(error.contains("cut short"), "{error}");
    let error = refused(&rig, sent(size, NEW, &[NEW, "more"])).await;
    assert!(error.contains("more than"), "{error}");
    let error = refused(&rig, sent(MAX_BYTES + 1, NEW, &[NEW])).await;
    assert!(error.contains("more than a daemon"), "{error}");
    let broken = stream::iter(
        [part(Part::Build(Build {
            size,
            sha256: Sha256::digest(NEW).to_vec(),
        }))]
        .into_iter()
        .chain([Err(Status::unavailable("The panel is stopping."))]),
    );
    let error = refused(&rig, broken).await;
    assert!(error.contains("stopping"), "{error}");
}

#[tokio::test]
async fn the_same_build_changes_nothing() {
    let rig = Rig::new();
    let before = fs::metadata(&rig.program).expect("there").ino();
    let staged = receive(whole(OLD), &rig.program).await.expect("read");
    assert!(staged.is_none());
    rig.holds(OLD);
    assert_eq!(fs::metadata(&rig.program).expect("there").ino(), before);
}

#[tokio::test]
async fn a_welcomed_build_stays() {
    let rig = Rig::new();
    // Left by an update that was cut short while it wrote.
    fs::write(beside(&rig.program, ".new"), "half").expect("written");
    let service = rig.service(NEW);
    recover(&rig.program, &rig.data, &service)
        .await
        .expect("cleared");
    let staged = receive(whole(NEW), &rig.program).await.expect("read");
    let staged = staged.expect("another build");
    let mode = fs::metadata(&staged.path).expect("there").permissions();
    assert_eq!(mode.mode() & 0o7777, 0o755);
    replace(staged, &rig.program, &rig.data, &service, SOON)
        .await
        .expect("updated");
    rig.holds(NEW);
    assert_eq!(service.restarts.get(), 1);
}

#[tokio::test]
async fn a_build_that_is_not_welcomed_is_undone() {
    let rig = Rig::new();
    let service = rig.service(OLD);
    let staged = receive(whole(NEW), &rig.program).await.expect("read");
    let error = replace(
        staged.expect("new"),
        &rig.program,
        &rig.data,
        &service,
        SOON,
    )
    .await
    .expect_err("rolled back");
    let error = format!("{error:#}");
    assert!(error.contains("the old one is back"), "{error}");
    assert!(error.contains("did not welcome"), "{error}");
    rig.holds(OLD);
    assert_eq!(service.restarts.get(), 2);
}

#[tokio::test]
async fn a_welcome_of_an_earlier_process_is_not_believed() {
    let rig = Rig::new();
    let service = rig.service("nothing");
    // The very build that is coming, welcomed by a process that is gone.
    let line = welcome_line(&Sha256::digest(NEW), 7);
    fs::write(rig.data.join(super::WELCOMED), line).expect("written");
    let staged = receive(whole(NEW), &rig.program).await.expect("read");
    replace(
        staged.expect("new"),
        &rig.program,
        &rig.data,
        &service,
        SOON,
    )
    .await
    .expect_err("rolled back");
    rig.holds(OLD);

    welcomed(&rig.data, &[1; 32]).expect("written");
    assert!(rig.data.join(super::WELCOMED).exists());
    forget_welcome(&rig.data).expect("removed");
    forget_welcome(&rig.data).expect("nothing there");
    assert!(!rig.data.join(super::WELCOMED).exists());
}

#[tokio::test]
async fn a_program_that_does_not_run_is_not_put_in_place() {
    let rig = Rig::new();
    let service = rig.service(NEW);
    let broken = "#!/bin/sh\nexit 1\n";
    let staged = receive(whole(broken), &rig.program).await.expect("read");
    replace(
        staged.expect("new"),
        &rig.program,
        &rig.data,
        &service,
        SOON,
    )
    .await
    .expect_err("refused");
    rig.holds(OLD);
    assert_eq!(service.restarts.get(), 0);
}

#[tokio::test]
async fn an_update_cut_short_is_finished_or_undone() {
    let rig = Rig::new();
    let old = beside(&rig.program, ".old");
    // Before the exchange.
    let service = rig.service(NEW);
    fs::hard_link(&rig.program, &old).expect("linked");
    recover(&rig.program, &rig.data, &service)
        .await
        .expect("cleared");
    rig.holds(OLD);
    assert_eq!(service.restarts.get(), 0);

    // After it, with a new daemon that was never welcomed.
    fs::rename(&rig.program, &old).expect("kept");
    fs::write(&rig.program, NEW).expect("written");
    recover(&rig.program, &rig.data, &service)
        .await
        .expect("undone");
    rig.holds(OLD);
    assert_eq!(service.restarts.get(), 1);

    // After it, with one that was.
    fs::rename(&rig.program, &old).expect("kept");
    fs::write(&rig.program, NEW).expect("written");
    service.restart().await.expect("restarted");
    recover(&rig.program, &rig.data, &service)
        .await
        .expect("finished");
    rig.holds(NEW);
    assert_eq!(service.restarts.get(), 2);
}

#[test]
fn two_updates_cannot_run_together() {
    let temp = tempfile::tempdir().expect("directory");
    let path = temp.path().join("lock");
    let held = lock(&path).expect("free");
    let error = lock(&path).expect_err("held");
    assert!(error.to_string().contains("another update"), "{error}");
    drop(held);
    lock(&path).expect("free again");
    assert_eq!(sha256_of(&path).expect("read")[..], Sha256::digest(b"")[..]);
}

#[test]
fn the_service_says_what_to_replace_and_with_which_settings() {
    let shown = |start: &str, environment: &str| {
        format!(
            "LoadState=loaded\nExecStart={{ path=/opt/a/akagane ; argv[]={start} ; \
             ignore_errors=no ; pid=0 ; status=0/0 }}\nEnvironment={environment}\n\
             EnvironmentFiles=/etc/akagane/akagane.env (ignore_errors=yes)\n"
        )
    };
    let missing = |_: &Path| Err(io::Error::from(io::ErrorKind::NotFound));
    let found = unit(&shown("/opt/a/akagane run", ""), missing).expect("read");
    assert_eq!(
        found,
        Unit {
            program: "/opt/a/akagane".into(),
            data_dir: "/var/lib/akagane".into(),
            panel: None,
        }
    );

    let file = |path: &Path| {
        assert_eq!(path, Path::new("/etc/akagane/akagane.env"));
        Ok("# AKAGANE_PANEL=no:1\nAKAGANE_DATA_DIR=\"/srv/node\"\nAKAGANE_PANEL=p:8443\n".into())
    };
    let run = "/opt/a/akagane run";
    let found = unit(&shown(run, "AKAGANE_DATA_DIR=/unit RUST_LOG=info"), file).expect("read");
    assert_eq!(found.data_dir, Path::new("/srv/node"));
    assert_eq!(found.panel.as_deref(), Some("p:8443"));

    let flags = "/opt/a/akagane --data-dir /flag run --panel=f:1";
    let found = unit(&shown(flags, ""), file).expect("read");
    assert_eq!(found.data_dir, Path::new("/flag"));
    assert_eq!(found.panel.as_deref(), Some("f:1"));

    let none = unit("LoadState=not-found\n", missing).expect_err("no service");
    assert!(none.to_string().contains("no akagane service"), "{none}");
}
