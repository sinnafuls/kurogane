//! Private networks: a Docker bridge of its own for each, on which the run containers of its
//! servers reach each other, beside the game network. It is internal: it leads nowhere else.
//!
//! What a server should be in is part of its settings. [`Engine::sync_private`] makes its
//! container match them, and is asked again until that has worked.

use std::{
    collections::{HashMap, HashSet},
    net::Ipv4Addr,
    sync::Arc,
};

use bollard::{
    models::{
        EndpointSettings, Ipam, IpamConfig, NetworkConnectRequest, NetworkCreateRequest,
        NetworkDisconnectRequest,
    },
    query_parameters::ListNetworksOptionsBuilder,
};
use ipnet::Ipv4Net;
use kurogane_core::private_network::valid_alias;
use kurogane_proto::v1::ServerSpec;
use uuid::Uuid;

use crate::{
    docker::{Engine, Kind, not_found},
    firewall,
};

/// The size of each network: 32 addresses.
pub const SUBNET_PREFIX: u8 = 27;
const PRIVATE: &str = "private";

/// What a server's settings ask for.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Wanted {
    pub network: Uuid,
    pub alias: String,
}

/// Held while a container is made to match, and by a start until the container runs, so that
/// none starts on a network that the server has left meanwhile.
pub type Membership = Arc<tokio::sync::Mutex<Option<Wanted>>>;

/// Checked like everything else the panel sends: the ID names a Docker network, and the alias
/// goes into Docker's name server.
pub fn parse(spec: &ServerSpec) -> Result<Option<Wanted>, String> {
    let Some(asked) = &spec.private_network else {
        return Ok(None);
    };
    let network = Uuid::parse_str(&asked.network_id)
        .map_err(|_| "private_network.network_id is not a UUID")?;
    if !valid_alias(&asked.alias) {
        return Err("private_network.alias is not a name a server can have".into());
    }
    Ok(Some(Wanted {
        network,
        alias: asked.alias.clone(),
    }))
}

impl Engine {
    /// What the names of this daemon's private networks begin with.
    pub fn private_prefix(&self) -> String {
        format!("{}-pn-", self.settings.namespace)
    }

    fn private_name(&self, network: Uuid) -> String {
        format!("{}{}", self.private_prefix(), network.simple())
    }

    /// Whether the network is there. An error when it is, but this daemon did not make it.
    async fn private_exists(&self, name: &str) -> Result<bool, String> {
        let found = match self.docker.inspect_network(name, None).await {
            Ok(found) => found,
            Err(error) if not_found(&error) => return Ok(false),
            Err(error) => return Err(format!("could not read the network {name}: {error}")),
        };
        let options = found.options.unwrap_or_default();
        let option = |key: &str| options.get(key).map(String::as_str);
        let ours = found.driver.as_deref() == Some("bridge")
            && found.internal == Some(true)
            && found.enable_ipv6 != Some(true)
            && option("com.docker.network.bridge.name") == Some(&firewall::bridge_name(name))
            && option("com.docker.network.bridge.enable_icc") == Some("true")
            && found
                .labels
                .unwrap_or_default()
                .get(&self.label("network"))
                .is_some_and(|label| label == PRIVATE);
        if ours {
            Ok(true)
        } else {
            Err(format!(
                "the Docker network {name} exists but was not made by this daemon"
            ))
        }
    }

    /// Every range that is taken on this machine, by an interface's route or by a network of
    /// Docker's that has none.
    async fn taken_ranges(&self) -> Result<Vec<Ipv4Net>, String> {
        let routes = tokio::fs::read_to_string("/proc/net/route")
            .await
            .map_err(|e| format!("could not read the machine's routes: {e}"))?;
        let mut taken = routes_in(&routes);
        let networks = self
            .docker
            .list_networks(None)
            .await
            .map_err(|e| format!("could not list the networks: {e}"))?;
        taken.extend(
            networks
                .into_iter()
                .filter_map(|network| network.ipam?.config)
                .flatten()
                .filter_map(|config| config.subnet?.parse::<Ipv4Net>().ok()),
        );
        Ok(taken)
    }

    /// Makes the network in the first free range of the pool.
    async fn create_private(&self, network: Uuid, name: &str) -> Result<(), String> {
        let pool = self.settings.private_network_pool.0;
        let taken = self.taken_ranges().await?;
        let free = pool
            .subnets(SUBNET_PREFIX)
            .map_err(|e| e.to_string())?
            .filter(|subnet| !taken.iter().any(|other| overlap(subnet, other)));
        for subnet in free {
            let options = [
                (
                    "com.docker.network.bridge.name",
                    firewall::bridge_name(name),
                ),
                ("com.docker.network.bridge.enable_icc", "true".to_owned()),
            ];
            let request = NetworkCreateRequest {
                name: name.to_owned(),
                driver: Some("bridge".into()),
                internal: Some(true),
                enable_ipv6: Some(false),
                ipam: Some(Ipam {
                    config: Some(vec![IpamConfig {
                        subnet: Some(subnet.to_string()),
                        ..Default::default()
                    }]),
                    ..Default::default()
                }),
                options: Some(options.map(|(k, v)| (k.to_owned(), v)).into()),
                labels: Some(
                    [
                        (self.label("network"), PRIVATE.to_owned()),
                        (self.label("private-network"), network.to_string()),
                    ]
                    .into(),
                ),
                ..Default::default()
            };
            match self.docker.create_network(request).await {
                Ok(_) => return Ok(()),
                // Taken since it was looked at.
                Err(error) if error.to_string().contains("overlap") => {}
                Err(error) => return Err(format!("could not create the network {name}: {error}")),
            }
        }
        Err(format!(
            "no range in {pool} is free for another private network; see \
             AKAGANE_PRIVATE_NETWORK_POOL"
        ))
    }

    /// The rules of a private network's bridge, then the network itself.
    async fn ensure_private(&self, network: Uuid, name: &str) -> Result<(), String> {
        let _held = self.network.lock().await;
        firewall::ensure_private(name).await?;
        if self.private_exists(name).await? {
            Ok(())
        } else {
            self.create_private(network, name).await
        }
    }

    async fn leave_network(&self, name: &str, container: &str) -> Result<(), String> {
        let request = NetworkDisconnectRequest {
            container: container.to_owned(),
            force: Some(false),
        };
        match self.docker.disconnect_network(name, request).await {
            Ok(()) => Ok(()),
            Err(error) if not_found(&error) => Ok(()),
            Err(error) => Err(format!("could not leave the network {name}: {error}")),
        }
    }

    /// Takes the server's run container out of every private network but the wanted one, and
    /// puts it into that one. Without a container, the network is made ready for it.
    pub async fn sync_private(&self, server: Uuid, wanted: Option<&Wanted>) -> Result<(), String> {
        let container = self.name(server, Kind::Run);
        let found = self.find(server, Kind::Run).await?;
        let there = found.is_some();
        let on = found
            .and_then(|found| found.network_settings?.networks)
            .unwrap_or_default();
        let wanted = wanted.map(|wanted| (wanted, self.private_name(wanted.network)));
        let prefix = self.private_prefix();
        let mut joined = false;
        for (name, endpoint) in on {
            if !name.starts_with(&prefix) {
                continue;
            }
            let right = wanted.as_ref().is_some_and(|(wanted, own)| {
                *own == name
                    && endpoint
                        .aliases
                        .is_some_and(|aliases| aliases.contains(&wanted.alias))
            });
            if right {
                joined = true;
            } else if self.private_exists(&name).await? {
                self.leave_network(&name, &container).await?;
            }
        }
        let Some((wanted, name)) = wanted else {
            return Ok(());
        };
        if self.private_exists(&name).await? && (joined || !there) {
            return Ok(());
        }
        self.ensure_private(wanted.network, &name).await?;
        if !there {
            return Ok(());
        }
        let request = NetworkConnectRequest {
            container,
            endpoint_config: Some(EndpointSettings {
                aliases: Some(vec![wanted.alias.clone()]),
                ..Default::default()
            }),
        };
        match self.docker.connect_network(&name, request).await {
            Ok(()) => Ok(()),
            // The container has gone meanwhile.
            Err(error) if not_found(&error) => Ok(()),
            Err(error) => Err(format!("could not join the network {name}: {error}")),
        }
    }

    /// Removes this daemon's private networks that no server is in any more. `wanted` is asked
    /// while no network can be made.
    pub async fn prune_private(
        &self,
        wanted: impl FnOnce() -> HashSet<Uuid>,
    ) -> Result<(), String> {
        let label = format!("{}={PRIVATE}", self.label("network"));
        let filters: HashMap<&str, Vec<String>> = [("label", vec![label])].into();
        let options = ListNetworksOptionsBuilder::default()
            .filters(&filters)
            .build();
        let _held = self.network.lock().await;
        let networks = self
            .docker
            .list_networks(Some(options))
            .await
            .map_err(|e| format!("could not list the networks: {e}"))?;
        let wanted: HashSet<String> = wanted()
            .into_iter()
            .map(|network| self.private_name(network))
            .collect();
        let mut problems = Vec::new();
        for name in networks.into_iter().filter_map(|network| network.name) {
            if wanted.contains(&name) || !name.starts_with(&self.private_prefix()) {
                continue;
            }
            // Docker refuses while a running container is on it: its server leaves first.
            match self.docker.remove_network(&name).await {
                Ok(()) => firewall::remove_private(&name).await?,
                Err(error) if not_found(&error) => {}
                Err(error) => problems.push(format!("could not remove {name}: {error}")),
            }
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems.join("; "))
        }
    }
}

fn overlap(a: &Ipv4Net, b: &Ipv4Net) -> bool {
    a.contains(&b.network()) || b.contains(&a.network())
}

/// The destinations of `/proc/net/route`, but for the default routes.
fn routes_in(table: &str) -> Vec<Ipv4Net> {
    // The kernel prints the address as the number that its bytes are in this machine's order.
    let address = |hex: &str| {
        let number = u32::from_str_radix(hex, 16).ok()?;
        Some(Ipv4Addr::from(number.to_ne_bytes()))
    };
    table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let destination = address(fields.get(1)?)?;
            let mask = address(fields.get(7)?)?;
            let length = u8::try_from(u32::from(mask).leading_ones()).ok()?;
            Ipv4Net::new(destination, length).ok()
        })
        .filter(|net| net.prefix_len() > 0)
        .collect()
}

#[cfg(test)]
mod tests {
    use ipnet::Ipv4Net;
    use kurogane_proto::v1::{PrivateNetwork, ServerSpec};

    use super::{overlap, parse, routes_in};

    #[test]
    fn a_range_that_a_route_leads_to_is_taken() {
        // A default route, then 172.20.128.0/20, as a little-endian machine prints them.
        let table = "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\n\
                     eth0\t00000000\t018014AC\t0003\t0\t0\t0\t00000000\n\
                     eth0\t008014AC\t00000000\t0001\t0\t0\t0\t00F0FFFF\n";
        let expected: Ipv4Net = "172.20.128.0/20".parse().expect("net");
        let routes = routes_in(table);
        if cfg!(target_endian = "little") {
            assert_eq!(routes, [expected]);
        }
        let inside = "172.20.130.0/27".parse().expect("net");
        let outside = "172.20.144.0/27".parse().expect("net");
        assert!(overlap(&inside, &expected) && !overlap(&outside, &expected));
    }

    #[test]
    fn only_a_uuid_and_a_plain_alias_are_taken() {
        let ask = |network_id: &str, alias: &str| {
            parse(&ServerSpec {
                private_network: Some(PrivateNetwork {
                    network_id: network_id.into(),
                    alias: alias.into(),
                }),
                ..Default::default()
            })
        };
        let id = "0192f7a0-0000-7000-8000-000000000000";
        assert!(ask(id, "lobby").is_ok_and(|wanted| wanted.is_some()));
        assert!(ask("../games", "lobby").is_err());
        assert!(ask(id, "Lobby").is_err());
        assert!(ask(id, "localhost").is_err());
        assert_eq!(parse(&ServerSpec::default()), Ok(None));
    }
}
