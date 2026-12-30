# Upgrading

Upgrade the panel first, then each node. Game servers keep running through both.

Read the release notes, and [back up](install.md#back-up-and-restore) the database and the data folder
before every upgrade. That backup is the only way back.

## The panel

Installed from a release, in its folder: replace `compose.yaml` with that of the new release, then
start it. Settings stay in `.env`, and changes of your own in `compose.override.yaml`.

```sh
curl -fLO https://github.com/sinnafuls/kurogane/releases/download/v0.2.0/compose.yaml
docker compose up -d --wait
```

Built from a checkout:

```sh
git pull
docker compose up -d --build --wait
```

To move from a checkout to releases, copy the release's `compose.yaml` and your `.env` and
`compose.override.yaml` to another folder, and run `docker compose up -d --wait` there. The project is
called `kurogane` in both, so it takes over the same volumes. Do not run `down --volumes` in the old
folder: that deletes them.

The panel applies database migrations when it starts. It answers nobody while it does, and while its
container is replaced.

## The nodes

Run this on each node:

```sh
sudo akagane update
```

It fetches the daemon from the panel and puts the old one back if the new one is not welcomed; see
[Update](install-node.md#update), also for a daemon from before that command. The service file is left
as it is. If the release notes say that it changed, run the new release's
[install script](install-node.md#install) instead, which replaces both.

## Versions

Kurogane has one version number for the panel, the daemon and the command line tool.

- A panel accepts daemons of its own minor version and the one before it, such as 0.3 and 0.2 for a
  0.3 panel. So do not skip a minor version of the panel without updating the nodes straight after:
  until then an older daemon cannot connect. Its game servers keep running meanwhile, and
  `sudo akagane update` works, because it does not need that connection.
- A newer minor version of the daemon than the panel's is accepted too, but not tested.
- A pre-release, such as `0.2.0-rc.1`, is for trying. It is not marked as the latest release or image.
- A published version is never changed. A fix gets a new number.

## Going back

The database cannot be migrated backwards, and an older panel does not start with a newer database.
To go back, restore the backup that you made before the upgrade, with the old `compose.yaml` in place
(or the old commit checked out). Everything done since the backup is lost, such as servers, users and
schedules made since. Files of game servers live on the nodes and stay as they are, so a server made
since the backup is left on its node without the panel knowing it.

```sh
docker compose stop panel
docker compose exec -T db dropdb -U kurogane --force kurogane
docker compose exec -T db createdb -U kurogane kurogane
docker compose exec -T db pg_restore -U kurogane -d kurogane --exit-on-error < kurogane.dump
docker compose run --rm -T --no-deps --entrypoint tar panel -C /var/lib/kurogane -xf - < kurogane-data.tar
docker compose up -d --wait
```

With a checkout, add `--build` to the last command. The database is dropped first because
`pg_restore --clean` would leave behind the tables that the upgrade added.

Then run `sudo akagane update` on each node: it takes whatever daemon the panel has, also an older one.

A panel that you built from a commit of `master` between `64b374b` and `c4356c4` cannot be upgraded:
it stops with `migration 14 was previously applied but has been modified`. No release is affected.

## What is tested

`tools/e2e-upgrade.sh` does this for real, and the release workflow runs it for every version before it
publishes: from the previous release, or from commit `3fb7c3e` for the first one. It starts the old
panel with a node that has a running game server, upgrades the panel, updates the node with
`sudo akagane update`, and then goes back from the backup. After each step it checks that the session
and a new sign-in with two-factor work, that the server and a file of it are there, that the game
server is the same container and was never stopped, and that a new command reaches it.

It runs on x86-64, with one node and a small shell script as the game. It does not test the move from a
checkout to a release's `compose.yaml` with your overrides, an upgrade over more than one version, or
ARM64.
