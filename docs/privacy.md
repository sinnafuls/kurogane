# Privacy

Kurogane sends no telemetry: no usage statistics, crash reports or update checks. These are all the connections it
opens. A new panel with no nodes connects only to its database.

## Panel

- PostgreSQL at `DATABASE_URL`: always.
- Mojang, PaperMC, Purpur, Fabric, Quilt, Forge and NeoForge: version lists, when someone chooses server software.
- Modrinth, CurseForge, FTB and Hangar: when someone searches or installs mods, plugins or modpacks.
- The same, with hashes of the installed files: when someone looks at or changes what is installed.
- Those services' file and image hosts, and GitHub and GitLab for files a modpack names: downloads and icons.
- The S3 storage an admin or a person added: to check it, and to keep and delete backups.
- The database hosts an admin added: to make, delete, query and export servers' databases.
- Cloudflare's API: once a token is added, to keep the DNS records of the panel's domain names.
- The mail server an admin set: for the email the panel sends.
- The Discord and other webhooks people added: when something they asked to hear about happens.
- mclo.gs: when a person shares a log.
- Another panel an admin connected: to migrate from it.

The panel looks up the names of these hosts in DNS. An admin can turn each content source off.

## Daemon (node)

- Its panel: enrolment, the control link, file transfers and `akagane update`.
- The local Docker engine, which pulls a server's images from their registries when the node lacks them.
- S3 storage, at addresses the panel signed: to store and fetch backups.
- Another panel's node over SFTP: to copy a server's files during a migration.
- A sleeping-enabled server's own port on the node: to count its players.

Install scripts and game servers run in containers and connect to whatever they are written to: the bundled
Minecraft templates download from the software's publishers, an imported egg from wherever its script says.
Extensions have no network access.

## Web app (browser)

- Only the panel: scripts, fonts, images and live updates. Its Content-Security-Policy allows nothing else.
- Links to other sites open only when a person follows them.
