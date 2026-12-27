//! Everything a node needs to know about a server, from what the panel stores.

use anyhow::Context;
use kurogane_db::{PgPool, servers, servers::ServerRow};
use kurogane_proto::v1::{self, stop_method::Method};
use kurogane_template::{Parser, ServerValues, Signal, Template};

pub(super) async fn server_spec(db: &PgPool, row: &ServerRow) -> anyhow::Result<v1::ServerSpec> {
    let template: Template =
        serde_json::from_str(&row.definition).context("the stored template cannot be read")?;
    let variables = servers::variables(db, row.id).await?.into_iter().collect();
    let bindings = servers::bindings(db, row.id).await?;
    let primary = bindings.first().context("the server has no port")?;
    let memory = u64::try_from(row.limits.memory_bytes)?;
    let resolved = template.resolve(
        &variables,
        &ServerValues {
            memory_bytes: memory,
            ip: &primary.ip,
            port: u16::try_from(primary.port)?,
        },
    );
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
    Ok(v1::ServerSpec {
        image: row.image.clone(),
        startup: resolved.startup,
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
        ready_contains: template.ready.map(|ready| ready.contains),
        stop: Some(v1::StopMethod {
            method: Some(stop),
            timeout_seconds: template.stop.timeout.0,
        }),
        install: Some(v1::InstallSpec {
            image: template.install.image,
            entrypoint: template.install.entrypoint,
            script: template.install.script,
            timeout_seconds: template.install.timeout.0,
        }),
        config_files: template
            .config_files
            .into_iter()
            .zip(resolved.config_values)
            .map(|(file, set)| v1::ConfigFile {
                path: file.path,
                parser: match file.parser {
                    Parser::Properties => v1::ConfigParser::Properties,
                }
                .into(),
                set: set.into_iter().collect(),
            })
            .collect(),
    })
}
