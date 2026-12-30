# Security

## Report a problem

Report it privately with [GitHub's form](https://github.com/sinnafuls/kurogane/security/advisories/new), not in an
issue. Say which version you run, what someone could do, and how to repeat it. Leave out real passwords, keys and
player data.

Fixes go into the newest release. Older ones do not get them, so update before you report.

## What counts

Kurogane assumes that every game server is hostile, because people upload their own jars, mods and scripts. These are
security problems:

- Leaving a game server's container, or reaching files outside that server's folder
- Seeing or changing a server without the permission for it, or getting an admin's rights
- A node, or someone who stole its certificate, reaching the data of other nodes
- An extension doing more than an admin approved
- Getting past sign-in, two-factor or the limits on attempts
- Making the panel send requests to private addresses

These are known, and part of how it works:

- **The daemon has the power of root on its machine**, because it controls Docker. So does anyone who takes it over.
- **Admins are trusted.** They can let a template's install script run as root in its container, and choose which
  extensions to install.
- **Whoever may write a server's files or use its console can run code in that server.** The container is the limit.

## Running it safely

Put the panel behind HTTPS, keep `secret.key` and the backups private, and give nodes a machine that does nothing else
of value. The [install guide](docs/install.md) says what to back up and what each file opens.
