# Installing a node

A node is a Linux machine that runs game servers for a panel. It only makes outgoing connections to
the panel, so the panel never needs to reach it.

The install script supports Debian 12 and 13 and Ubuntu 22.04 and 24.04, on x86-64 and ARM64, with
systemd. It has been run on clean Debian 13 and Ubuntu 24.04 cloud images in x86-64 virtual machines,
with a daemon built from source: with Docker to install, it took under a minute on Debian and a little
over one on Ubuntu. Debian 12, Ubuntu 22.04 and ARM64 have not been tried.

## What the node needs

- Docker Engine 29.10 or newer. The daemon speaks Docker's API 1.57 only, so older engines refuse it,
  as does the `docker.io` package of Debian and Ubuntu.
- Docker with its iptables firewall backend and the default seccomp profile. Its user namespace
  remapping (`userns-remap`) is not supported.
- `iptables` and `df`.
- systemd's cgroup driver in Docker and cgroup v2, which are the defaults where this was tested.
  Without them the daemon still runs, but Docker can miss an out-of-memory kill, so that a server
  shows as stopped instead of out of memory. It logs a warning.
- A kernel and Docker that can limit memory, swap, CPU and processes. The daemon refuses to start a
  server when any of these is missing, and says which.
- An outgoing connection to the panel's node port (8443 by default).

## Why the daemon runs as root

It adds firewall rules, and it gives each server's files to the unprivileged user that the server
runs as. Access to the Docker socket is as powerful as root in any case. The systemd unit keeps only
these capabilities:

| Capability | Used for |
|---|---|
| `CAP_CHOWN` | Giving server files to the container's user |
| `CAP_DAC_OVERRIDE`, `CAP_FOWNER` | Reading, measuring and deleting files that user owns, and clearing up after an install that ran as root |
| `CAP_NET_ADMIN` | Firewall rules |
| `CAP_NET_RAW` | Firewall rules where `iptables` is the legacy variant |

Game servers never run as root.

## Install

Create the node in the panel and copy its token, which is shown once and is valid for 15 minutes. The
panel also shows its node address, `HOST:PORT`. The panel's node port has to be reachable from the
node: see [Connect nodes on other machines](install.md#connect-nodes-on-other-machines).

On the node, take the script from the [release](https://github.com/sinnafuls/kurogane/releases) that
your panel runs, with its number in place of `0.1.0`:

```sh
curl -fLO https://github.com/sinnafuls/kurogane/releases/download/v0.1.0/install-node.sh
sudo bash install-node.sh --panel panel.example.com:8443 --install-docker
```

A minimal Debian may need `sudo apt-get update && sudo apt-get install -y curl` first.

The script asks for the token and does not show it. It can also read it from standard input, but never
takes it as an argument, which would put it in the process list and your shell history. Then it:

1. checks the system, the processor, systemd and Docker;
2. downloads the daemon and its service file, and checks them against the release's `SHA256SUMS`,
   both over HTTPS. If `gh` is installed and signed in as root, it checks their
   [attestations](install.md#verify-a-download) too, and otherwise says that it did not;
3. enrols the node, installs both files, starts the service and waits for the panel to welcome it.

With `--install-docker` it installs Docker Engine from Docker's own repository if there is none.
Without it, the script stops and prints the commands that would do it. It does not replace a Docker
that is too old; remove that one first.

It can be run again. An enrolled node keeps its identity and needs no new token. If enrolment or the
installation of the files fails, nothing is left installed, apart from Docker if the script installed
it. If the panel does not welcome the daemon within a minute, the daemon stays installed and keeps
trying; `journalctl -u akagane` says why.

To install a daemon that you have already, such as one you built, give it with the service file:

```sh
sudo bash install-node.sh --panel panel.example.com:8443 --binary ./akagane --unit ./akagane.service
```

The key and certificates are kept in the data directory, which only the daemon's user may enter.
The daemon closes an existing data directory of its own to others, and refuses to use one that is
open and holds something else.

The daemon accepts the panel only if its certificate authority matches the fingerprint inside the
token, so the token is never sent to anyone else.

### By hand, or from source

The release has `akagane-x86_64` and `akagane-aarch64`, linked statically, and `akagane.service`. On
any other system with systemd, or with your own build (`cargo build --release -p akagane` with the
Rust version the repository pins, which makes `target/release/akagane`):

```sh
sudo install -m 0755 akagane /usr/local/bin/akagane
sudo install -m 0644 akagane.service /etc/systemd/system/akagane.service
read -rs TOKEN
printf '%s\n' "$TOKEN" | sudo akagane enroll --panel panel.example.com:8443 --token-stdin
sudo systemctl daemon-reload
sudo systemctl enable --now akagane
journalctl -u akagane -f
```

## Settings

Each setting is a flag or an environment variable. For the service, put variables in
`/etc/akagane/akagane.env`.

| Flag | Variable | Default | Meaning |
|---|---|---|---|
| `--panel HOST:PORT` | `AKAGANE_PANEL` | saved at enrolment | The panel's node address |
| `--data-dir` | `AKAGANE_DATA_DIR` | `/var/lib/akagane` | Keys, state and server files |
| `--docker-network` | `AKAGANE_DOCKER_NETWORK` | `akagane` | The bridge network for game servers |
| `--namespace` | `AKAGANE_NAMESPACE` | `kurogane` | Prefix of container names and labels |
| `--container-user` | `AKAGANE_CONTAINER_USER` | `988:988` | UID and GID inside containers, never 0 |
| `--sftp-listen` | `AKAGANE_SFTP_LISTEN` | `0.0.0.0:2022` | Where SFTP listens; empty for no SFTP |
| `--private-network-pool` | `AKAGANE_PRIVATE_NETWORK_POOL` | `10.213.0.0/16` | The private IPv4 range that private networks are cut from, 32 addresses each |
| | `RUST_LOG` | `info` | Log filter |

The unit allows writing only to `/var/lib/akagane`. If you move the data directory, add it to the
unit with `ReadWritePaths=`. Choose the container user before installing servers: changing it later
does not change who owns existing files.

## SFTP

SFTP clients connect straight to the node, so they need a port that they can reach: allow TCP 2022
in the machine's firewall and in any firewall in front of it. It is the only incoming connection the
daemon takes.

To use another port, or to listen on one address only, set `AKAGANE_SFTP_LISTEN` to `ADDRESS:PORT`
in `/etc/akagane/akagane.env` and restart the service. The daemon tells the panel the port, so there
is nothing to change there. Set it to nothing for no SFTP. If the daemon cannot listen there, because
the port is taken for example, it logs why, runs without SFTP and tries again every 10 seconds. It
logs again if the reason changes.

A port below 1024 needs `CAP_NET_BIND_SERVICE`, which the service does not have. To grant it, run
`sudo systemctl edit akagane`, add these two lines and restart the service. The capability is added to
those that the unit already lists.

```ini
[Service]
CapabilityBoundingSet=CAP_NET_BIND_SERVICE
```

The daemon makes an Ed25519 host key on its first start, in `sftp_host_key` in the data directory,
and keeps it across restarts. Its SHA256 fingerprint is what an SFTP client shows on the first
connection. The daemon never replaces a key that it cannot read: it offers no SFTP and logs why. If
you remove the file and restart, a new key is made and clients warn that it has changed.

Passwords are checked by the panel, so nobody can sign in while the node is not connected to it, and
open sessions end after 30 seconds without it.

SFTP has been tried with OpenSSH 9.6. FileZilla and WinSCP have not been tried.

## What a game server can and cannot do

Each server runs with a read-only root, no capabilities, `no-new-privileges`, the default seccomp
profile and hard limits on memory (no swap), CPU and processes. It can write only to its own
directory and to a 100 MiB `/tmp`. Game servers cannot reach each other, except those that their owner
put in one private network, where every port of one is open to the others. None can reach anything in
`169.254.0.0/16`, where cloud providers serve machine credentials.

They **can** reach the internet, your local network and services listening on this machine. Do not
run anything on a node, or next to it, that trusts whoever can connect to it. Some clouds also serve
credentials outside `169.254.0.0/16`; block those addresses yourself.

A node does what its panel asks, with no limits of its own on memory, CPU or images. Whoever takes
over the panel can use the whole machine.

The daemon adds two firewall rules for its own network, in the `DOCKER-USER` and `INPUT` chains,
with the comment `akagane:<network>`. It checks them every 5 seconds, puts them back if they are
gone, and moves them back to the top if a rule that could let the traffic through has got ahead of
them. After a change of `--docker-network` it keeps looking after the rules of the earlier network
for as long as a server runs on it. If the rules cannot be put back, no server is started, but
servers that already run are not stopped.

Disk limits are enforced by measuring every 10 seconds, not by a filesystem quota: a server over
its limit is stopped and not started again until files are removed, but it can exceed the limit
between two measurements. A server over its limit gets 10 seconds to stop before it is killed,
whatever its template allows. A server may also have at most 1,000,000 files and folders, so that
empty ones cannot use up the file system's inodes, and one whose files cannot be measured is
treated as over its limit.

## Installs that run as root

Imported eggs for Debian install in `ghcr.io/sinnafuls/kurogane-installer`, which has the common
packages built in, so that most need no root. See [the image's notes](../deploy/installer/README.md).

An admin can let a template's install script run as root, for scripts that install system packages.
Such a container has a writable root file system and the capabilities `CHOWN`, `DAC_OVERRIDE`,
`FOWNER`, `SETGID` and `SETUID`, and otherwise the restrictions above. It can still reach what a game
server can reach on the network. Turn it on only for scripts that you trust.

Trusting the script is not enough by itself. A reinstall runs it as root over files that the server's
owner controls, with the owner's variable values in its environment. The script must be safe with
those too: it must not execute or source anything from the server's directory, and variables such as
`BASH_ENV` or `LD_PRELOAD` must not be among the ones an owner can set.

Its disk use counts towards the server's limit wherever it writes: the server's directory, the
container's writable layer and the few files Docker keeps for the container on the host. Only the
install's own files and folders are counted, so other servers' activity does not affect it. This
needs the container's root file system to be an overlay, as it is with Docker's `overlay2` and
containerd's `overlayfs`.

The daemon waits 2 seconds after one measurement before it begins the next, and a measurement may
take up to 30 seconds. One that fails or takes longer is tried once more, then the install is
stopped. An install can therefore exceed the limit for a while, though no single file can grow larger
than the limit. Files that are deleted while still held open are in no count. As a backstop, the
install is stopped when a file system it writes to has less than 5 % or 1 GiB free, whichever is
less.

When the install ends, however it ends, the daemon gives the server's files to the container user and
removes setuid and setgid bits. A file that already is so is left alone. One that also has a name
outside the server's directory is not changed there: a copy takes its place inside, which has to fit
in the disk limit. If it does not, the install fails and the server does not start until the files
can be handed over.

If the daemon restarts during an install, the server stays `installing` until the daemon has removed
the install container and handed the files over. It retries while Docker does not answer, and the
server can be deleted meanwhile. While the daemon is not running, an install container keeps running
as root with no time limit and no measuring.

Root installs have been tried with Docker's containerd image store (the `overlayfs` driver). The
classic `overlay2` driver has not been tried.

## Stopping and restarting

Stopping or restarting the daemon leaves game servers running, and it picks them up again. What a
server prints meanwhile is read back from Docker's log, which holds 30 MB per server. The panel
receives at most the newest 1000 lines, and at most about 1000 lines per second of output; a gap in
the line numbers marks what was dropped.

Restarting Docker or the machine has not been tested.

## Update

After updating the panel, run this on each node:

```sh
sudo akagane update
```

The daemon comes from the node's own panel, over the node port and with the node's certificate, and
nothing else is accepted in its place. If the node has the panel's build already, nothing changes.
Otherwise the command puts the new program in place and restarts the service, which leaves game
servers running. If the panel has not welcomed the new daemon within 60 seconds, the old one is put
back and the command says why; `journalctl -u akagane` has what the new one logged. Ctrl+C does not
stop the command once it has begun to replace the program.

It needs root and the `akagane` service. It replaces the program that the service runs and reads the
service's settings, so those given by hand on the command line do not count. The service file is left
as it is.

An update that was cut short, by a power failure for example, is cleared up by the next one. Until
then the earlier daemon is `akagane.old` beside the program. If `akagane`
itself no longer runs, do it with that one: `sudo /usr/local/bin/akagane.old update`.

The panel of a release holds the daemon for x86-64 and ARM64, so every node can update from it. A panel
built from source holds the one for its own processor.

**A daemon from before this command** does not have it, and a node with another processor than a panel
built from source gets nothing from it. Update such a node with the install script, which keeps its
identity, or by hand with the new program:

```sh
sudo install -m 0755 akagane /usr/local/bin/akagane
sudo systemctl restart akagane
```

## Removing a node

Delete its servers in the panel first. Then:

```sh
sudo systemctl disable --now akagane
sudo docker network rm akagane
sudo iptables -S | grep akagane:akagane   # delete these rules with iptables -D
sudo rm -rf /var/lib/akagane /etc/akagane /etc/systemd/system/akagane.service /usr/local/bin/akagane
```
