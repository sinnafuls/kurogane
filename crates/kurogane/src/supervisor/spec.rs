//! Everything a node needs to know about a server, from what the panel stores.

use anyhow::Context;
use kurogane_db::{PgPool, mounts, private_networks, servers, servers::ServerRow};
use kurogane_proto::v1::{self, stop_method::Method};
use kurogane_template::{ConfigValue, Parser, ServerValues, Signal, Template};

/// The template capability that sleeping needs.
pub(crate) const CAN_SLEEP: &str = "minecraft-java";

/// The server's settings come to more than a node takes.
#[derive(Debug, thiserror::Error)]
#[error("its config files get too large with these values")]
pub(super) struct TooLarge;

pub(super) async fn server_spec(db: &PgPool, row: &ServerRow) -> anyhow::Result<v1::ServerSpec> {
    let bindings = servers::bindings(db, row.id).await?;
    server_spec_with(db, row, &bindings).await
}

/// The settings with other ports than the server has now: those of the node it is moving to.
pub(crate) async fn server_spec_with(
    db: &PgPool,
    row: &ServerRow,
    bindings: &[servers::Binding],
) -> anyhow::Result<v1::ServerSpec> {
    let definition = servers::definition(db, row.template_id)
        .await?
        .context("the server's template is gone")?;
    let template: Template =
        serde_json::from_str(&definition).context("the stored template cannot be read")?;
    let variables = servers::variables(db, row.id).await?.into_iter().collect();
    let primary = bindings.first().context("the server has no port")?;
    let memory = u64::try_from(row.limits.memory_bytes)?;
    let resolved = template.resolve(
        &variables,
        &ServerValues {
            memory_bytes: memory,
            // The container is on a bridge network and cannot bind the node's own address.
            ip: "0.0.0.0",
            port: u16::try_from(primary.port)?,
        },
    );
    anyhow::ensure!(!resolved.too_large, TooLarge);
    let stop = match (&template.stop.command, template.stop.signal) {
        (Some(command), _) => Method::Command(command.clone()),
        (None, signal) => Method::Signal(
            match signal {
                Some(Signal::Int) => "SIGINT",
                Some(Signal::Quit) => "SIGQUIT",
                Some(Signal::Term) | None => "SIGTERM",
            }
            .into(),
        ),
    };
    // Asked by the game's own protocol, which only these speak.
    let can_sleep = template.capabilities.iter().any(|c| c == CAN_SLEEP);
    let sleep = match row.sleep_after_minutes.filter(|_| can_sleep) {
        Some(minutes) => Some(v1::Sleep {
            after_seconds: u32::try_from(minutes)? * 60,
            ip: primary.ip.clone(),
            port: u32::try_from(primary.port)?,
        }),
        None => None,
    };
    Ok(v1::ServerSpec {
        sleep,
        private_network: private_networks::of_server(db, row.id)
            .await?
            .map(|(network, alias)| v1::PrivateNetwork {
                network_id: network.to_string(),
                alias,
            }),
        mounts: mounts::of_server(db, row.id)
            .await?
            .into_iter()
            .map(|mount| v1::Mount {
                source: mount.source,
                target: mount.target,
                read_only: mount.read_only,
            })
            .collect(),
        image: row.image.clone(),
        startup: row.startup.clone().unwrap_or(template.startup),
        environment: resolved.environment.into_iter().collect(),
        ports: bindings
            .iter()
            .map(|binding| {
                Ok(v1::PortBinding {
                    ip: binding.ip.clone(),
                    port: u32::try_from(binding.port)?,
                    udp: binding.udp,
                })
            })
            .collect::<anyhow::Result<_>>()?,
        limits: Some(v1::Limits {
            memory_bytes: memory,
            cpu_percent: u32::try_from(row.limits.cpu_percent)?,
            disk_bytes: u64::try_from(row.limits.disk_bytes)?,
            processes: u32::try_from(row.process_limit)?,
        }),
        ready_contains: template
            .ready
            .map(|ready| ready.contains)
            .unwrap_or_default(),
        stop: Some(v1::StopMethod {
            method: Some(stop),
            timeout_seconds: template.stop.timeout.0,
        }),
        install: Some(v1::InstallSpec {
            image: template.install.image,
            entrypoint: template.install.entrypoint,
            script: template.install.script,
            timeout_seconds: template.install.timeout.0,
            root: template.install.root,
        }),
        config_files: template
            .config_files
            .into_iter()
            .zip(resolved.config_values)
            .map(|(file, values)| {
                let booleans = values
                    .iter()
                    .filter(|(_, value)| matches!(value, ConfigValue::Boolean(_)))
                    .map(|(key, _)| key.clone())
                    .collect();
                let set = values.into_iter().map(|(key, value)| match value {
                    ConfigValue::Boolean(value) => (key, value.to_string()),
                    ConfigValue::Text(text) => (key, text),
                });
                v1::ConfigFile {
                    path: file.path,
                    parser: match file.parser {
                        Parser::Properties => v1::ConfigParser::Properties,
                        Parser::Yaml => v1::ConfigParser::Yaml,
                        Parser::Json => v1::ConfigParser::Json,
                        Parser::Xml => v1::ConfigParser::Xml,
                        Parser::Ini => v1::ConfigParser::Ini,
                        Parser::File => v1::ConfigParser::File,
                    }
                    .into(),
                    set: set.collect(),
                    booleans,
                }
            })
            .collect(),
    })
}
