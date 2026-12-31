//! The containers, images and network the daemon makes, and every restriction on them.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    net::IpAddr,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use bollard::{
    Docker,
    models::{
        ContainerCreateBody, ContainerInspectResponse, EndpointSettings, HealthConfig, HostConfig,
        HostConfigLogConfig, Mount, MountType, NetworkCreateRequest, PortBinding, ResourcesUlimits,
        RestartPolicy, RestartPolicyNameEnum, SystemInfoCgroupDriverEnum,
        SystemInfoCgroupVersionEnum,
    },
    query_parameters::{
        CreateContainerOptionsBuilder, CreateImageOptionsBuilder, InspectContainerOptionsBuilder,
        InspectImageOptions, KillContainerOptionsBuilder, ListContainersOptionsBuilder,
        RemoveContainerOptionsBuilder,
    },
};
use futures_util::TryStreamExt;
use kurogane_proto::v1::ServerSpec;
use uuid::Uuid;

use crate::{config::Settings, firewall, mounts};

/// Where the server's files are in the containers that run it, which is what yolks expect.
const HOME: &str = "/home/container";
/// Where they are while the install script runs.
const INSTALL_DIR: &str = "/mnt/server";
const SCRIPT: &str = "/mnt/install/install.sh";
/// What an install that an admin let run as root keeps, to install system packages.
const ROOT_CAPABILITIES: [&str; 5] = ["CHOWN", "DAC_OVERRIDE", "FOWNER", "SETGID", "SETUID"];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Run,
    Install,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Run => "run",
            Self::Install => "install",
        }
    }
}

/// The address on the game network, or where `--docker-network` was changed since the
/// container was made, on the one it was made on.
fn game_address(
    mut networks: BTreeMap<String, EndpointSettings>,
    game: &str,
    private: &str,
) -> Option<IpAddr> {
    let parse = |network: EndpointSettings| network.ip_address?.parse().ok();
    match networks.remove(game) {
        Some(network) => parse(network),
        None => networks
            .into_iter()
            .filter(|(name, _)| !name.starts_with(private))
            .find_map(|(_, network)| parse(network)),
    }
}

pub struct Engine {
    pub docker: Docker,
    pub settings: Settings,
    /// Two servers starting at once must not both set up the network and its rules.
    pub(crate) network: tokio::sync::Mutex<()>,
    /// Each server's containers go into a slice of their own, see [`Engine::oom_kills`].
    slices: AtomicBool,
}

/// Outlives the server's containers, so its counters can still be read when one has gone.
fn slice_name(server: Uuid) -> String {
    format!("akagane-{}.slice", server.simple())
}

fn slice_dir(server: Uuid) -> PathBuf {
    Path::new("/sys/fs/cgroup/akagane.slice").join(slice_name(server))
}

pub fn not_found(error: &bollard::errors::Error) -> bool {
    matches!(
        error,
        bollard::errors::Error::DockerResponseServerError {
            status_code: 404,
            ..
        }
    )
}

impl Engine {
    pub fn connect(settings: Settings) -> anyhow::Result<Self> {
        Ok(Self {
            docker: Docker::connect_with_unix_defaults()?,
            settings,
            network: tokio::sync::Mutex::new(()),
            slices: AtomicBool::new(false),
        })
    }

    /// Puts back whichever firewall rule is missing, for the game network and for any other
    /// that a server of this daemon still runs on, as after --docker-network was changed.
    pub async fn guard_network(&self) -> Result<(), String> {
        let mut networks = BTreeSet::from([self.settings.docker_network.clone()]);
        let mut problems = Vec::new();
        match self.networks_in_use().await {
            Ok(used) => networks.extend(used),
            Err(problem) => problems.push(problem),
        }
        let _held = self.network.lock().await;
        let private = self.private_prefix();
        for network in networks {
            let ensured = if network.starts_with(&private) {
                firewall::ensure_private(&network).await
            } else {
                firewall::ensure(&network).await
            };
            if let Err(problem) = ensured {
                problems.push(problem);
            }
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems.join("; "))
        }
    }

    /// The networks that this daemon's running containers are on.
    async fn networks_in_use(&self) -> Result<Vec<String>, String> {
        let filters: HashMap<&str, Vec<String>> = [("label", vec![self.label("server")])].into();
        let options = ListContainersOptionsBuilder::default()
            .filters(&filters)
            .build();
        let running = self
            .docker
            .list_containers(Some(options))
            .await
            .map_err(|e| format!("could not list the containers: {e}"))?;
        Ok(running
            .into_iter()
            .filter_map(|c| c.network_settings?.networks)
            .flat_map(HashMap::into_keys)
            .collect())
    }

    /// A running container's address on the game network, which is the one the daemon asks
    /// the game at. Never one of a private network.
    pub async fn game_address(&self, container: &str) -> Option<IpAddr> {
        let found = self.docker.inspect_container(container, None).await.ok()?;
        game_address(
            found.network_settings?.networks?.into_iter().collect(),
            &self.settings.docker_network,
            &self.private_prefix(),
        )
    }

    /// Processes of this server the kernel has killed for memory since its slice was made.
    pub fn oom_kills(&self, server: Uuid) -> u64 {
        std::fs::read_to_string(slice_dir(server).join("memory.events"))
            .ok()
            .and_then(|events| {
                events
                    .lines()
                    .find_map(|line| line.strip_prefix("oom_kill "))?
                    .parse()
                    .ok()
            })
            .unwrap_or(0)
    }

    /// Lets systemd forget the slice of a server that is gone.
    pub async fn remove_slice(&self, server: Uuid) {
        if !slice_dir(server).exists() {
            return;
        }
        let stopped = tokio::process::Command::new("systemctl")
            .args(["stop", &slice_name(server)])
            .kill_on_drop(true)
            .status()
            .await;
        // An empty slice left behind costs next to nothing, so the delete still succeeds.
        if !stopped
            .as_ref()
            .is_ok_and(std::process::ExitStatus::success)
        {
            tracing::warn!(%server, ?stopped, "could not remove the server's slice");
        }
    }

    pub fn server_dir(&self, server: Uuid) -> PathBuf {
        self.settings
            .data_dir
            .join("servers")
            .join(server.to_string())
    }

    /// Where files for a server are written before they are moved into its directory:
    /// outside it, on the same file system. No server ID starts with a dot.
    pub fn staging_dir(&self, server: Uuid) -> PathBuf {
        self.settings
            .data_dir
            .join("servers/.staging")
            .join(server.to_string())
    }

    /// Outside the server's directory, so the server cannot change it.
    pub fn script_path(&self, server: Uuid) -> PathBuf {
        self.settings
            .data_dir
            .join("install")
            .join(format!("{server}.sh"))
    }

    /// There while an install that runs as root may have left files that are not yet the
    /// container user's.
    pub fn hand_over_marker(&self, server: Uuid) -> PathBuf {
        self.script_path(server).with_extension("root")
    }

    pub fn name(&self, server: Uuid, kind: Kind) -> String {
        match kind {
            Kind::Run => format!("{}-{server}", self.settings.namespace),
            Kind::Install => format!("{}-{server}-install", self.settings.namespace),
        }
    }

    pub(crate) fn label(&self, what: &str) -> String {
        format!("{}.{what}", self.settings.namespace)
    }

    /// Refuses unless this Docker can enforce every restriction, and the network and firewall
    /// are as they should be.
    pub async fn prepare(&self) -> Result<(), String> {
        let info = self
            .docker
            .info()
            .await
            .map_err(|e| format!("Docker is not answering: {e}"))?;
        for (has, what) in [
            (info.memory_limit, "memory limits"),
            (info.swap_limit, "swap limits"),
            (info.cpu_cfs_quota, "CPU limits"),
            (info.pids_limit, "process limits"),
        ] {
            if has != Some(true) {
                return Err(format!("this Docker cannot enforce {what}"));
            }
        }
        let security = info.security_options.unwrap_or_default();
        if !security
            .iter()
            .any(|option| option.starts_with("name=seccomp") && !option.contains("unconfined"))
        {
            return Err("this Docker has no default seccomp profile".into());
        }
        if security.iter().any(|option| option.contains("name=userns")) {
            return Err("Docker's user namespace remapping is not supported".into());
        }
        let backend = info.firewall_backend.and_then(|f| f.driver);
        if backend
            .as_deref()
            .is_some_and(|b| !b.starts_with("iptables"))
        {
            return Err("Docker must use its iptables firewall backend".into());
        }
        // Docker's own flag now and then misses a kill; the kernel's count does not.
        let slices = info.cgroup_driver == Some(SystemInfoCgroupDriverEnum::SYSTEMD)
            && info.cgroup_version == Some(SystemInfoCgroupVersionEnum::_2);
        if !slices {
            tracing::warn!(
                "without systemd's cgroup driver and cgroup v2, an out-of-memory kill can go \
                 unnoticed"
            );
        }
        self.slices.store(slices, Ordering::Relaxed);
        self.guard_network().await?;
        let _held = self.network.lock().await;
        self.ensure_network().await
    }

    async fn ensure_network(&self) -> Result<(), String> {
        let name = &self.settings.docker_network;
        let bridge = firewall::bridge_name(name);
        let options: HashMap<String, String> = [
            ("com.docker.network.bridge.name", bridge.as_str()),
            ("com.docker.network.bridge.enable_icc", "false"),
        ]
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .into();
        let existing = match self.docker.inspect_network(name, None).await {
            Ok(network) => network,
            Err(error) if not_found(&error) => {
                self.docker
                    .create_network(NetworkCreateRequest {
                        name: name.clone(),
                        driver: Some("bridge".into()),
                        enable_ipv6: Some(false),
                        options: Some(options),
                        labels: Some([(self.label("network"), "games".to_owned())].into()),
                        ..Default::default()
                    })
                    .await
                    .map_err(|e| format!("could not create the network {name}: {e}"))?;
                return Ok(());
            }
            Err(error) => return Err(format!("could not read the network {name}: {error}")),
        };
        let found = existing.options.unwrap_or_default();
        if existing.driver.as_deref() != Some("bridge")
            || existing.enable_ipv6 == Some(true)
            || options.iter().any(|(k, v)| found.get(k) != Some(v))
        {
            return Err(format!(
                "the Docker network {name} exists but was not made for game servers; remove it \
                 or choose another with --docker-network"
            ));
        }
        Ok(())
    }

    /// Pulls the image if it is not here, and refuses one that would add writable volumes.
    pub async fn ensure_image(&self, image: &str) -> Result<(), String> {
        let inspect = || {
            self.docker
                .inspect_image(image, None::<InspectImageOptions>)
        };
        let found = match inspect().await {
            Ok(found) => found,
            Err(error) if not_found(&error) => {
                // Without a tag or digest Docker would pull every tag.
                let last = image.rsplit('/').next().unwrap_or(image);
                let reference = if last.contains(':') || image.contains('@') {
                    image.to_owned()
                } else {
                    format!("{image}:latest")
                };
                let options = CreateImageOptionsBuilder::default()
                    .from_image(&reference)
                    .build();
                self.docker
                    .create_image(Some(options), None, None)
                    .try_for_each(|_| async { Ok(()) })
                    .await
                    .map_err(|e| format!("could not pull {image}: {e}"))?;
                inspect()
                    .await
                    .map_err(|e| format!("could not read {image}: {e}"))?
            }
            Err(error) => return Err(format!("could not read {image}: {error}")),
        };
        let volumes = found.config.and_then(|c| c.volumes).unwrap_or_default();
        if let Some(volume) = volumes.iter().find(|v| *v != HOME && *v != INSTALL_DIR) {
            return Err(format!(
                "{image} declares a volume at {volume}, which would be writable without a limit"
            ));
        }
        Ok(())
    }

    fn body(
        &self,
        server: Uuid,
        kind: Kind,
        spec: &ServerSpec,
    ) -> Result<ContainerCreateBody, String> {
        let path_text = |path: PathBuf| {
            path.into_os_string()
                .into_string()
                .map_err(|_| "the data directory's path is not text".to_owned())
        };
        let bind = |source: String, target: &str, read_only: bool| Mount {
            typ: Some(MountType::BIND),
            source: Some(source),
            target: Some(target.to_owned()),
            read_only: Some(read_only),
            ..Default::default()
        };
        let limits = spec.limits.unwrap_or_default();
        let memory = i64::try_from(limits.memory_bytes).map_err(|_| "too much memory")?;
        let home = if kind == Kind::Run { HOME } else { INSTALL_DIR };
        let mut environment: BTreeMap<&str, &str> = spec
            .environment
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        environment.insert("STARTUP", &spec.startup);
        environment.insert("HOME", home);
        let mut mounts = vec![bind(path_text(self.server_dir(server))?, home, false)];
        let mut exposed = Vec::new();
        let mut bindings: HashMap<String, Option<Vec<PortBinding>>> = HashMap::new();
        let (mut entrypoint, mut command, mut image) = (None, None, spec.image.clone());
        match kind {
            // Only the server itself: an install never gets them.
            Kind::Run => {
                mounts.extend(mounts::binds(&spec.mounts, &self.settings.mounts.0)?);
                for port in &spec.ports {
                    let protocol = if port.udp { "udp" } else { "tcp" };
                    let key = format!("{}/{protocol}", port.port);
                    if !exposed.contains(&key) {
                        exposed.push(key.clone());
                    }
                    bindings
                        .entry(key)
                        .or_default()
                        .get_or_insert_default()
                        .push(PortBinding {
                            host_ip: Some(port.ip.clone()),
                            host_port: Some(port.port.to_string()),
                        });
                }
            }
            Kind::Install => {
                let install = spec.install.as_ref().ok_or("install is missing")?;
                image.clone_from(&install.image);
                entrypoint = Some(vec![install.entrypoint.clone()]);
                command = Some(vec![SCRIPT.to_owned()]);
                mounts.push(bind(path_text(self.script_path(server))?, SCRIPT, true));
            }
        }
        let user = self.settings.container_user;
        // Only ever the install: a server never runs as root.
        let root = kind == Kind::Install && spec.install.as_ref().is_some_and(|i| i.root);
        // One file alone cannot pass the disk limit between two looks at it.
        let largest = i64::try_from(limits.disk_bytes).map_err(|_| "too much disk")?;
        Ok(ContainerCreateBody {
            image: Some(image),
            user: Some(if root {
                "0:0".to_owned()
            } else {
                format!("{}:{}", user.uid, user.gid)
            }),
            env: Some(
                environment
                    .iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect(),
            ),
            working_dir: Some(home.to_owned()),
            entrypoint,
            cmd: command,
            attach_stdin: Some(true),
            open_stdin: Some(true),
            stdin_once: Some(false),
            tty: Some(false),
            // A health check would run commands the daemon knows nothing about.
            healthcheck: Some(HealthConfig {
                test: Some(vec!["NONE".into()]),
                ..Default::default()
            }),
            exposed_ports: Some(exposed),
            labels: Some(
                [
                    (self.label("server"), server.to_string()),
                    (self.label("kind"), kind.as_str().to_owned()),
                ]
                .into(),
            ),
            host_config: Some(HostConfig {
                cap_drop: Some(vec!["ALL".into()]),
                cap_add: root.then(|| ROOT_CAPABILITIES.map(str::to_owned).to_vec()),
                ulimits: root.then(|| {
                    vec![ResourcesUlimits {
                        name: Some("fsize".into()),
                        soft: Some(largest),
                        hard: Some(largest),
                    }]
                }),
                security_opt: Some(vec!["no-new-privileges".into()]),
                privileged: Some(false),
                readonly_rootfs: Some(!root),
                // No /dev/shm, and the message queues Docker still mounts are read-only: /tmp
                // and the server's directory are the only places to write.
                ipc_mode: Some("none".into()),
                tmpfs: Some(
                    [
                        ("/tmp", "rw,exec,nosuid,nodev,size=100m,mode=1777"),
                        ("/dev/mqueue", "ro,noexec,nosuid,nodev,size=4k"),
                    ]
                    .map(|(k, v)| (k.to_owned(), v.to_owned()))
                    .into(),
                ),
                // Docker tells systemd the memory limit but not the swap limit, so a
                // `systemctl daemon-reload` would let a running server swap without bound.
                annotations: Some(
                    [(
                        "org.systemd.property.MemorySwapMax".to_owned(),
                        "uint64 0".to_owned(),
                    )]
                    .into(),
                ),
                mounts: Some(mounts),
                cgroup_parent: self
                    .slices
                    .load(Ordering::Relaxed)
                    .then(|| slice_name(server)),
                memory: Some(memory),
                memory_swap: Some(memory),
                nano_cpus: Some(i64::from(limits.cpu_percent) * 10_000_000),
                pids_limit: Some(i64::from(limits.processes)),
                network_mode: Some(self.settings.docker_network.clone()),
                port_bindings: Some(bindings),
                init: Some(true),
                restart_policy: Some(RestartPolicy {
                    name: Some(RestartPolicyNameEnum::NO),
                    maximum_retry_count: None,
                }),
                log_config: Some(HostConfigLogConfig {
                    typ: Some("json-file".into()),
                    config: Some(
                        [("max-size", "10m"), ("max-file", "3")]
                            .map(|(k, v)| (k.to_owned(), v.to_owned()))
                            .into(),
                    ),
                }),
                ..Default::default()
            }),
            ..Default::default()
        })
    }

    /// Creates the container, replacing an earlier one. Returns its ID.
    pub async fn create(
        &self,
        server: Uuid,
        kind: Kind,
        spec: &ServerSpec,
    ) -> Result<String, String> {
        let body = self.body(server, kind, spec)?;
        self.remove(server, kind).await?;
        let name = self.name(server, kind);
        let created = self
            .docker
            .create_container(
                Some(CreateContainerOptionsBuilder::default().name(&name).build()),
                body,
            )
            .await
            .map_err(|e| format!("could not create the container: {e}"))?;
        // Docker warns when it leaves out something that was asked for.
        if !created.warnings.is_empty() {
            self.remove(server, kind).await?;
            return Err(format!(
                "Docker would not apply every restriction: {}",
                created.warnings.join("; ")
            ));
        }
        Ok(created.id)
    }

    /// The server's container, if this daemon made one. A container that only has the name is
    /// someone else's and is never touched.
    pub async fn find(
        &self,
        server: Uuid,
        kind: Kind,
    ) -> Result<Option<ContainerInspectResponse>, String> {
        let name = self.name(server, kind);
        match self.docker.inspect_container(&name, None).await {
            Ok(found) => {
                let ours = found
                    .config
                    .as_ref()
                    .and_then(|c| c.labels.as_ref())
                    .and_then(|l| l.get(&self.label("server")))
                    == Some(&server.to_string());
                if ours {
                    Ok(Some(found))
                } else {
                    Err(format!(
                        "a container named {name} belongs to something else"
                    ))
                }
            }
            Err(error) if not_found(&error) => Ok(None),
            Err(error) => Err(format!("could not look at the container {name}: {error}")),
        }
    }

    pub async fn remove(&self, server: Uuid, kind: Kind) -> Result<(), String> {
        let Some(id) = self.find(server, kind).await?.and_then(|c| c.id) else {
            return Ok(());
        };
        let options = RemoveContainerOptionsBuilder::default()
            .force(true)
            .v(true)
            .build();
        match self.docker.remove_container(&id, Some(options)).await {
            Ok(()) => Ok(()),
            Err(error) if not_found(&error) => Ok(()),
            Err(error) => Err(format!("could not remove the container: {error}")),
        }
    }

    /// Where the running install `container` writes outside its mounts.
    pub async fn written_to(&self, container: &str) -> Result<Written, String> {
        // Docker can call a container running while its process is already on the way out,
        // and such a process has no mounts to read. It is asked again until one of the two
        // is settled.
        let asked = std::time::Instant::now();
        loop {
            let found = self
                .docker
                .inspect_container(container, None)
                .await
                .map_err(|e| e.to_string())?;
            let state = found.state.unwrap_or_default();
            let upper = match state.pid.filter(|pid| *pid > 0) {
                Some(pid) => upper_directory(&format!("/proc/{pid}/mountinfo"))?,
                None => None,
            };
            // Only a container that has ended needs no directory: Docker tells its size.
            if upper.is_some() || state.running != Some(true) {
                let kept = [
                    found.hosts_path,
                    found.hostname_path,
                    found.resolv_conf_path,
                ]
                .into_iter()
                .flatten()
                .map(PathBuf::from)
                .collect();
                return Ok(Written { upper, kept });
            }
            if asked.elapsed() > UPPER_DEADLINE {
                return Err(
                    "its root file system is not an overlay, which root installs need".into(),
                );
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Bytes and entries of an ended container's writable layer, as Docker tells them. For one
    /// that ended before its directory was known: asking takes long when there is much in it.
    pub async fn layer_usage(&self, container: &str) -> Result<(u64, u64), String> {
        let options = InspectContainerOptionsBuilder::default().size(true).build();
        let found = self
            .docker
            .inspect_container(container, Some(options))
            .await
            .map_err(|e| e.to_string())?;
        let bytes = found
            .size_rw
            .and_then(|size| u64::try_from(size).ok())
            .ok_or("Docker does not tell its size")?;
        let changes = self
            .docker
            .container_changes(container)
            .await
            .map_err(|e| e.to_string())?;
        Ok((bytes, changes.map_or(0, |changes| changes.len() as u64)))
    }

    pub async fn signal(&self, container: &str, signal: &str) {
        let options = KillContainerOptionsBuilder::default()
            .signal(signal)
            .build();
        // Fails when the container has already ended, which is what was wanted.
        if let Err(error) = self.docker.kill_container(container, Some(options)).await {
            tracing::debug!(container, signal, %error, "signal not delivered");
        }
    }
}

/// How long a running container may take to show where it writes.
const UPPER_DEADLINE: Duration = Duration::from_secs(10);

/// What an install writes to, outside its mounts.
pub struct Written {
    /// The writable layer. None when the container ended before it could be asked.
    pub upper: Option<PathBuf>,
    /// The files Docker keeps for the container on the host, which root in it can write.
    pub kept: Vec<PathBuf>,
}

/// The directory that takes what is written to the root of the process with this mount table.
/// None when the process is gone, or its root is not an overlay.
fn upper_directory(mountinfo: &str) -> Result<Option<PathBuf>, String> {
    let table = match std::fs::read_to_string(mountinfo) {
        Ok(table) => table,
        // It is ending or has ended: ESRCH while being read, EINVAL once it has no mounts.
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound
                || matches!(e.raw_os_error(), Some(3 | 22)) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(format!("{mountinfo}: {e}")),
    };
    Ok(upper_of(&table))
}

fn upper_of(table: &str) -> Option<PathBuf> {
    // The last mount on `/` is the one in effect.
    let root = table
        .lines()
        .rfind(|line| line.split(' ').nth(4) == Some("/"))?;
    let (_, options) = root.split_once(" - overlay ")?;
    let upper = options
        .split([' ', ','])
        .find_map(|option| option.strip_prefix("upperdir="))?;
    // The kernel writes these as octal.
    Some(PathBuf::from(
        upper.replace("\\040", " ").replace("\\134", "\\"),
    ))
}

#[cfg(test)]
mod upper_tests {
    #[test]
    fn the_writable_layer_is_the_upper_directory_of_the_root_mount() {
        let table = "22 1 8:32 / / rw - ext4 /dev/sdd rw\n\
            583 275 0:85 / / rw,relatime - overlay overlay rw,lowerdir=/a:/b,upperdir=/s/1\\0402/fs,workdir=/w\n\
            584 583 0:86 / /proc rw - proc proc rw\n";
        assert_eq!(super::upper_of(table), Some("/s/1 2/fs".into()));
        assert_eq!(
            super::upper_of("22 1 8:32 / / rw - btrfs /dev/sdd rw\n"),
            None
        );
        assert_eq!(super::upper_of(""), None);
    }
}

#[cfg(test)]
mod address_tests {
    use bollard::models::EndpointSettings;

    use super::game_address;

    #[test]
    fn the_game_is_asked_on_the_game_network() {
        let at = |name: &str, ip: &str| {
            let endpoint = EndpointSettings {
                ip_address: Some(ip.to_owned()),
                ..Default::default()
            };
            (name.to_owned(), endpoint)
        };
        let private = at("kurogane-pn-1", "10.213.0.2");
        let game = at("akagane", "172.18.0.2");
        let of = |networks: &[&(String, EndpointSettings)]| {
            let networks = networks.iter().map(|network| (*network).clone()).collect();
            game_address(networks, "akagane", "kurogane-pn-").map(|ip| ip.to_string())
        };
        assert_eq!(of(&[&private, &game]).as_deref(), Some("172.18.0.2"));
        // Made before --docker-network was changed.
        let old = at("earlier", "172.19.0.2");
        assert_eq!(of(&[&private, &old]).as_deref(), Some("172.19.0.2"));
        assert_eq!(of(&[&private]), None);
    }
}
