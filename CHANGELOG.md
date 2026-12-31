# Changelog

What changed in each version. The release workflow takes the notes of a release from the section
with its number.

## 0.2.0

Still an early release. Back up the database and the data folder before upgrading: the database cannot
be migrated back. Then update each node with `sudo akagane update`.

New:

- Private networks: servers of one owner on one node reach each other by a name, on a network of
  their own that leads nowhere else. Every port of a server is open to the others in it.
- Self-service: give a person a budget of servers, memory, CPU and disk, and they make their own
  servers within it. Budgets do not bind admins.
- A public status page, with the servers and incidents that an admin chooses to show.
- Git deploy: put the files of a Git repository on a server, by hand or on a push.
- For Rust servers, wipes and uMod plugins. uMod is off until an admin turns it on.
- Schedules that start on events, and steps that call a webhook.
- Resource history and alerts, banners, live players, a Votifier tester, and Console doctor, which
  explains known errors.
- Template groups.
- `kurogane-mcp`, which lets AI assistants look at your servers with an API key.
- A guide to installing and writing extensions.

Several of these are extensions that ship with the panel: an admin installs them on the Extensions page.

Changed:

- Audit log entries are deleted once they are 365 days old. Before, they were kept for ever. Export
  the log before upgrading if you need older ones.
- An import from another panel is given up after 24 hours.

Fixed:

- A database failure while a node reconnected could keep the panel from handling the reports of every
  node until the database was back.

The panel refuses private networks on a node with an older daemon. Networks are cut from
`10.213.0.0/16`; set `AKAGANE_PRIVATE_NETWORK_POOL` if that range is needed for something else.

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
