# Changelog

What changed in each version. The release workflow takes the notes of a release from the section
with its number.

## Unreleased

- Private networks: servers of one owner on one node reach each other by a name, on a network of
  their own that leads nowhere else. Every port of a server is open to the others in it.

Update the nodes before using private networks (`sudo akagane update` on each): the panel refuses them
on a node with an older daemon. Networks are cut from `10.213.0.0/16`; set
`AKAGANE_PRIVATE_NETWORK_POOL` if that range is needed for something else.

## 0.1.0

An early release, the first. Kurogane is in early development: do not use it for servers you care
about.

- A panel in one image, with PostgreSQL, run with Docker Compose.
- Nodes run the Akagane daemon, which connects out to the panel over mutual TLS. Each game server is
  a Docker container without root or capabilities, with limits on memory, CPU, processes and disk.
- A live console, resource use, a file manager and SFTP.
- Templates, with Minecraft (Paper) included, and an importer for Pterodactyl eggs.
- Backups, schedules, server databases, transfers between nodes, and mods and plugins.
- Users with permissions on servers, two-factor sign-in, API keys and an audit log.
- Extensions, branding, profile pictures, and light and dark themes.
- Static builds of the daemon and the command line tool for x86-64 and ARM64, a script that sets up a
  node on Debian or Ubuntu, and signed build attestations for everything released.

Nodes need Docker Engine 29.10 or newer. Only x86-64 nodes and Chromium-based browsers have been tested.
