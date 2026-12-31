//! Checks what the panel sends before it is stored or acted on.

use std::net::IpAddr;

use kurogane_proto::v1::{ConfigParser, ServerSpec, stop_method::Method};

const SIGNALS: [&str; 4] = ["SIGINT", "SIGTERM", "SIGQUIT", "SIGKILL"];
/// Set by the daemon in every container.
const RESERVED: [&str; 2] = ["STARTUP", "HOME"];
/// The kernel runs nothing with a longer variable, name and `=` included.
const MAX_VARIABLE_BYTES: usize = 128 * 1024 - 1;
const MAX_ENVIRONMENT_BYTES: usize = 512 * 1024;
const MAX_CONFIG_FILES: usize = 64;
/// In all config files together.
const MAX_CONFIG_KEYS: usize = 1024;
const MAX_CONFIG_KEY_BYTES: usize = 2048;
const MAX_CONFIG_VALUE_BYTES: usize = 64 * 1024;

fn image_is_plain(image: &str) -> bool {
    !image.is_empty() && !image.starts_with('-') && image.chars().all(|c| c.is_ascii_graphic())
}

/// A relative path that names a file below the server's directory.
fn relative_file(path: &str) -> bool {
    !path.is_empty()
        && !path.contains('\0')
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

/// The first thing wrong with the settings, naming the field.
pub fn check(spec: &ServerSpec) -> Result<(), String> {
    if !image_is_plain(&spec.image) {
        return Err("image must name a container image".into());
    }
    let limits = spec.limits.unwrap_or_default();
    for (field, value) in [
        ("limits.memory_bytes", limits.memory_bytes),
        ("limits.cpu_percent", limits.cpu_percent.into()),
        ("limits.disk_bytes", limits.disk_bytes),
        ("limits.processes", limits.processes.into()),
    ] {
        // Docker reads 0 as "no limit".
        if value == 0 || i64::try_from(value).is_err() {
            return Err(format!("{field} must be above 0"));
        }
    }
    if spec.startup.contains('\0') || "STARTUP=".len() + spec.startup.len() > MAX_VARIABLE_BYTES {
        return Err("startup is too long or has a character that cannot be set".into());
    }
    let mut total = spec.startup.len();
    for (name, value) in &spec.environment {
        let length = name.len() + 1 + value.len();
        total = total.saturating_add(length);
        if name.is_empty()
            || name.contains(['=', '\0'])
            || value.contains('\0')
            || RESERVED.contains(&name.as_str())
            || length > MAX_VARIABLE_BYTES
        {
            return Err("environment has a name or value that cannot be set".into());
        }
    }
    if total > MAX_ENVIRONMENT_BYTES {
        return Err("environment is too large".into());
    }
    for port in &spec.ports {
        // Below 1024 are the machine's own services, and the panel never gives one out.
        if port.ip.parse::<IpAddr>().is_err() || !(1024..=65535).contains(&port.port) {
            return Err(format!(
                "ports has an invalid binding {:?}:{}",
                port.ip, port.port
            ));
        }
    }
    if let Some(sleep) = &spec.sleep {
        let published = |p: &kurogane_proto::v1::PortBinding| {
            !p.udp && p.ip == sleep.ip && p.port == sleep.port
        };
        if sleep.after_seconds == 0 || !spec.ports.iter().any(published) {
            return Err("sleep needs after_seconds above 0 and one of the TCP ports".into());
        }
    }
    let Some(stop) = &spec.stop else {
        return Err("stop is missing".into());
    };
    match &stop.method {
        Some(Method::Command(command)) if !command.contains(['\n', '\r']) => {}
        Some(Method::Signal(signal)) if SIGNALS.contains(&signal.as_str()) => {}
        _ => return Err("stop needs a one-line command or a known signal".into()),
    }
    if stop.timeout_seconds == 0 {
        return Err("stop.timeout_seconds must be above 0".into());
    }
    let Some(install) = &spec.install else {
        return Err("install is missing".into());
    };
    if !image_is_plain(&install.image) {
        return Err("install.image must name a container image".into());
    }
    if install.entrypoint.is_empty() || install.entrypoint.contains('\0') {
        return Err("install.entrypoint must name a program".into());
    }
    if install.timeout_seconds == 0 {
        return Err("install.timeout_seconds must be above 0".into());
    }
    let keys: usize = spec.config_files.iter().map(|file| file.set.len()).sum();
    if spec.config_files.len() > MAX_CONFIG_FILES || keys > MAX_CONFIG_KEYS {
        return Err("config_files has too many files or keys".into());
    }
    for file in &spec.config_files {
        if file.set.iter().any(|(key, value)| {
            key.len() > MAX_CONFIG_KEY_BYTES || value.len() > MAX_CONFIG_VALUE_BYTES
        }) {
            return Err("config_files has a key or value that is too long".into());
        }
        if !relative_file(&file.path) {
            return Err("config_files.path must stay inside the server's directory".into());
        }
        if file.parser() == ConfigParser::Unspecified {
            return Err("config_files.parser is not one this daemon knows".into());
        }
    }
    crate::private_network::parse(spec)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use kurogane_proto::v1::{
        ConfigFile, InstallSpec, Limits, PortBinding, ServerSpec, StopMethod, stop_method::Method,
    };

    use super::check;

    fn valid() -> ServerSpec {
        ServerSpec {
            image: "a:1".into(),
            limits: Some(Limits {
                memory_bytes: 1,
                cpu_percent: 1,
                disk_bytes: 1,
                processes: 1,
            }),
            stop: Some(StopMethod {
                method: Some(Method::Signal("SIGINT".into())),
                timeout_seconds: 1,
            }),
            install: Some(InstallSpec {
                image: "a:1".into(),
                entrypoint: "sh".into(),
                script: String::new(),
                timeout_seconds: 1,
                root: false,
            }),
            config_files: vec![ConfigFile {
                path: "config/a.properties".into(),
                parser: 1,
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn missing_limits_and_escaping_paths_are_refused_by_name() {
        assert_eq!(check(&valid()), Ok(()));
        for field in ["memory_bytes", "cpu_percent", "disk_bytes", "processes"] {
            let mut spec = valid();
            if let Some(limits) = spec.limits.as_mut() {
                match field {
                    "memory_bytes" => limits.memory_bytes = 0,
                    "cpu_percent" => limits.cpu_percent = 0,
                    "disk_bytes" => limits.disk_bytes = 0,
                    _ => limits.processes = 0,
                }
            }
            assert!(check(&spec).is_err_and(|e| e.contains(field)), "{field}");
        }
        for (number, ok) in [(22, false), (1023, false), (1024, true), (65536, false)] {
            let mut spec = valid();
            spec.ports = vec![PortBinding {
                ip: "127.0.0.1".into(),
                port: number,
                udp: false,
            }];
            assert_eq!(check(&spec).is_ok(), ok, "{number}");
        }
        for parser in [0, 99] {
            let mut spec = valid();
            spec.config_files[0].parser = parser;
            assert!(check(&spec).is_err(), "{parser}");
        }
        for (name, value, ok) in [
            ("A", "x; $(id)\n=y", true),
            ("A", "\0", false),
            ("A=B", "", false),
            ("", "", false),
            ("HOME", "/root", false),
            ("STARTUP", "id", false),
        ] {
            let mut spec = valid();
            spec.environment = [(name.to_owned(), value.to_owned())].into();
            assert_eq!(check(&spec).is_ok(), ok, "{name} {value:?}");
        }
        let mut spec = valid();
        spec.environment = [("A".to_owned(), "x".repeat(128 * 1024))].into();
        assert!(check(&spec).is_err());
        spec.environment = (0..5)
            .map(|n| (n.to_string(), "x".repeat(120 * 1024)))
            .collect();
        assert!(check(&spec).is_err());
        let mut spec = valid();
        spec.install.as_mut().expect("install").entrypoint = "ba\0sh".into();
        assert!(check(&spec).is_err());
        let keys = |files: usize, keys: usize, key: usize, value: usize| {
            let mut spec = valid();
            let mut file = spec.config_files[0].clone();
            file.set = (0..keys)
                .map(|n| (format!("{n:0key$}"), "v".repeat(value)))
                .collect();
            spec.config_files = vec![file; files];
            check(&spec).is_ok()
        };
        assert!(keys(64, 16, 2048, 1) && keys(1, 1024, 4, 1) && keys(1, 1, 4, 64 * 1024));
        assert!(!keys(65, 1, 4, 1) && !keys(1, 1025, 4, 1) && !keys(5, 205, 4, 1));
        assert!(!keys(1, 1, 2049, 1) && !keys(1, 1, 4, 64 * 1024 + 1));
        for path in ["/etc/passwd", "../x", "a/../../x", "a//b", "", "a/"] {
            let mut spec = valid();
            spec.config_files[0].path = path.into();
            assert!(check(&spec).is_err(), "{path}");
        }
    }
}
