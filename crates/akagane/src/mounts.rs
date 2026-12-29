//! Directories of this machine that may be shown inside servers' containers. The panel names
//! them; what is allowed is decided here, and nothing the panel says is taken on trust.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, bail};
use bollard::models::{Mount, MountBindOptions, MountBindOptionsPropagationEnum, MountType};
use kurogane_proto::v1 as proto;

/// As many as the panel puts on a server.
const MOST: usize = 10;
const MAX_TARGET_CHARS: usize = 255;
/// Of the machine. A mount may neither be in one of these nor hold one.
const MACHINE: [&str; 6] = ["/proc", "/sys", "/dev", "/etc", "/run", "/var/run"];
/// Of the container. No mount may cover one of these, or be put into one.
const TAKEN: [&str; 12] = [
    "/home/container",
    "/mnt/server",
    "/tmp",
    "/proc",
    "/sys",
    "/dev",
    "/etc",
    "/run",
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
];

/// One is in the other, or they are the same.
fn overlap(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

/// A directory, written as it really is: no link in it or on the way, no `.`, `..` or
/// needless `/`.
fn real_directory(path: &str) -> Result<(), String> {
    let real = fs::canonicalize(path).map_err(|e| format!("{path:?} cannot be opened: {e}"))?;
    // Not as paths, which would call "/a/./b/" the same as "/a/b".
    if real.as_os_str() != path {
        return Err(format!(
            "{path:?} is a link, is reached through one, or is not written as {real:?}"
        ));
    }
    if !real.is_dir() {
        return Err(format!("{path:?} is not a directory"));
    }
    Ok(())
}

/// Looks over `AKAGANE_MOUNTS` when the daemon starts. `data` is the daemon's own directory,
/// `docker` the one of Docker.
pub fn check_allowed(allowed: &[String], data: &Path, docker: &Path) -> anyhow::Result<()> {
    let real = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let mut kept: Vec<PathBuf> = vec![data.to_owned(), real(data), docker.to_owned(), real(docker)];
    for path in MACHINE.map(Path::new) {
        kept.extend([path.to_owned(), real(path)]);
    }
    for (number, path) in allowed.iter().enumerate() {
        if !Path::new(path).is_absolute() {
            bail!("AKAGANE_MOUNTS: {path:?} is not an absolute path");
        }
        real_directory(path)
            .map_err(anyhow::Error::msg)
            .context("AKAGANE_MOUNTS")?;
        if let Some(other) = kept.iter().find(|k| overlap(Path::new(path), k)) {
            bail!("AKAGANE_MOUNTS: {path:?} is in {other:?}, or holds it");
        }
        // Servers that can write to the outer one could put a link in the way of the inner.
        let mut others = allowed.iter().skip(number + 1);
        if let Some(other) = others.find(|o| overlap(Path::new(path), Path::new(o))) {
            bail!("AKAGANE_MOUNTS: {path:?} and {other:?} are one inside the other");
        }
    }
    Ok(())
}

fn check_target(target: &str) -> Result<(), String> {
    let plain = target
        .strip_prefix('/')
        .is_some_and(|rest| rest.split('/').all(|part| !matches!(part, "" | "." | "..")));
    if !plain || target.contains('\0') || target.chars().count() > MAX_TARGET_CHARS {
        return Err(format!("{target:?} is not a path a mount can be put at"));
    }
    if let Some(taken) = TAKEN
        .iter()
        .find(|t| overlap(Path::new(target), t.as_ref()))
    {
        return Err(format!(
            "A mount cannot be at {target:?}, because of {taken}"
        ));
    }
    Ok(())
}

/// What a server's container gets for the mounts in its settings, or why it cannot start.
///
/// Docker's API has no `nosuid` or `nodev` for a bind mount: it keeps the flags of the file
/// system it comes from. In the container `no-new-privileges` makes setuid bits do nothing,
/// and without capabilities no device can be made.
pub fn binds(wanted: &[proto::Mount], allowed: &[String]) -> Result<Vec<Mount>, String> {
    if wanted.len() > MOST {
        return Err(format!("A server can have at most {MOST} mounts"));
    }
    let mut binds = Vec::with_capacity(wanted.len());
    for (number, mount) in wanted.iter().enumerate() {
        let source = &mount.source;
        if !allowed.contains(source) {
            return Err(format!(
                "This node does not allow {source:?} to be mounted; see AKAGANE_MOUNTS"
            ));
        }
        // It was so when the daemon started.
        real_directory(source)?;
        check_target(&mount.target)?;
        let mut others = wanted.iter().skip(number + 1);
        if others.any(|o| overlap(Path::new(&mount.target), Path::new(&o.target))) {
            return Err(format!("Two mounts are at {:?} or inside it", mount.target));
        }
        binds.push(Mount {
            typ: Some(MountType::BIND),
            source: Some(source.clone()),
            target: Some(mount.target.clone()),
            read_only: Some(mount.read_only),
            bind_options: Some(MountBindOptions {
                propagation: Some(MountBindOptionsPropagationEnum::RPRIVATE),
                // Only what was allowed, not what is mounted below it, which would also
                // stay writable under a read-only mount on an older kernel.
                non_recursive: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        });
    }
    Ok(binds)
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::symlink, path::Path};

    use kurogane_proto::v1::Mount;

    use super::{binds, check_allowed, check_target};

    #[test]
    fn only_plain_directories_apart_from_the_daemons_and_the_machines_are_allowed() {
        let base = tempfile::tempdir().expect("tempdir");
        let base = fs::canonicalize(base.path()).expect("real");
        let at = |name: &str| base.join(name).to_str().expect("text").to_owned();
        for dir in ["data/servers", "docker/volumes", "maps/inner", "other"] {
            fs::create_dir_all(base.join(dir)).expect("mkdir");
        }
        fs::write(base.join("file"), "").expect("write");
        symlink(base.join("maps"), base.join("link")).expect("link");
        symlink("/etc", base.join("etc")).expect("link");
        let check =
            |list: &[String]| check_allowed(list, &base.join("data"), &base.join("docker")).is_ok();
        assert!(check(&[]));
        assert!(check(&[at("maps"), at("other")]));
        for bad in [
            at("missing"),
            at("file"),
            at("link"),
            at("link/inner"),
            at("etc"),
            at("maps/"),
            at("maps/./inner"),
            at("maps/../other"),
            "maps".into(),
            "/".into(),
            base.to_str().expect("text").into(),
            at("data"),
            at("data/servers"),
            at("docker/volumes"),
            "/etc".into(),
            "/proc".into(),
            "/sys/fs".into(),
            "/dev".into(),
            "/run".into(),
            "/var/run".into(),
        ] {
            assert!(!check(std::slice::from_ref(&bad)), "{bad}");
        }
        assert!(!check(&[at("maps"), at("maps/inner")]));
        assert!(!check(&[at("maps/inner"), at("maps")]));
    }

    #[test]
    fn a_target_stays_clear_of_what_the_container_needs() {
        for good in [
            "/data",
            "/mnt/maps",
            "/home/other",
            "/var/x",
            "/libs",
            "/tmpfiles",
        ] {
            assert!(check_target(good).is_ok(), "{good}");
        }
        assert!(check_target(&format!("/{}", "é".repeat(254))).is_ok());
        let long = format!("/{}", "a".repeat(255));
        for bad in [
            "",
            "data",
            "/",
            "//data",
            "/data/",
            "/a/./b",
            "/a/../etc",
            "/data\0x",
            "/home",
            "/mnt",
            "/home/container",
            "/home/container/maps",
            "/mnt/server/x",
            "/tmp",
            "/proc",
            "/sys/x",
            "/dev/shm",
            "/etc/passwd",
            "/run",
            "/usr/local",
            "/bin",
            "/sbin",
            "/lib/x",
            &long,
        ] {
            assert!(check_target(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_source_is_one_of_the_allowed_ones_exactly() {
        let base = tempfile::tempdir().expect("tempdir");
        let base = fs::canonicalize(base.path()).expect("real");
        let dir = base.join("maps");
        fs::create_dir_all(dir.join("inner")).expect("mkdir");
        let dir = dir.to_str().expect("text");
        let allowed = [dir.to_owned()];
        let mount = |source: &str, target: &str| Mount {
            source: source.into(),
            target: target.into(),
            read_only: true,
        };
        let made = binds(&[mount(dir, "/maps")], &allowed).expect("allowed");
        assert_eq!(made[0].read_only, Some(true));
        for source in [
            format!("{dir}/inner"),
            format!("{dir}/"),
            format!("{dir}/../maps"),
            base.to_str().expect("text").to_owned(),
            "/".to_owned(),
            String::new(),
        ] {
            let made = binds(&[mount(&source, "/maps")], &allowed);
            assert!(made.is_err(), "{source}");
        }
        for second in ["/maps", "/maps/x"] {
            let two = [mount(dir, "/maps"), mount(dir, second)];
            assert!(binds(&two, &allowed).is_err(), "{second}");
        }
        assert!(binds(&[mount(dir, "/a/b"), mount(dir, "/a")], &allowed).is_err());
        assert!(binds(&[mount(dir, "/a"), mount(dir, "/ab")], &allowed).is_ok());
        // Changed into a link after the daemon started.
        fs::rename(dir, base.join("moved")).expect("rename");
        symlink("/etc", Path::new(dir)).expect("link");
        assert!(binds(&[mount(dir, "/maps")], &allowed).is_err());
    }
}
