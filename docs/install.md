# Installing Kurogane

You need Docker Engine 25 or newer with a current Compose plugin. Only Engine 29 on x86-64 and
Chromium-based browsers have been tested. Releases are built for x86-64 and ARM64; the ARM64 build is
started and smoke-tested by the release workflow, and has not been tried on a machine in use.

## Start

Each [release](https://github.com/sinnafuls/kurogane/releases) has a `compose.yaml` that names its
image, `ghcr.io/sinnafuls/kurogane`. Put it in a folder called `kurogane` and start it, with the
number of the release in place of `0.1.0`:

```sh
mkdir kurogane && cd kurogane
curl -fLO https://github.com/sinnafuls/kurogane/releases/download/v0.1.0/compose.yaml
docker compose up -d --wait
```

The first start generates a database password and keeps it in a Docker volume; there is nothing to
configure. The panel listens on <http://localhost:8080>, and for nodes on port 8443, both on this
machine only. To check what you downloaded, see [Verify a download](#verify-a-download).

Run the commands below in that folder.

## Create the first admin

```sh
docker compose exec panel kurogane admin create --username admin --email you@example.com
```

It asks for a password of at least 12 characters, twice. Then open
<http://localhost:8080> and sign in. Admins must use two-factor sign-in unless you change that under
Users, so have an authenticator app ready: the first sign-in sets it up and shows recovery codes once.

If Kurogane runs on a server without a browser, forward the port over SSH from your own
computer (`ssh -L 8080:localhost:8080 you@server`) and open the same address.

## Settings

Put the settings you need in a file called `.env` beside `compose.yaml`, one `NAME=value` a line, and
run `docker compose up -d`. A checkout has [`.env.example`](../.env.example) to start from.

The image sets `KUROGANE_DAEMON_DIR` itself, to the directory with the daemon that nodes fetch with
`sudo akagane update`, so there is nothing to set. A panel run outside the image has no daemon to
hand out unless the variable names a directory with a file `akagane-x86_64` or `akagane-aarch64`.

| Setting | Default | Meaning |
| --- | --- | --- |
| `KUROGANE_PORT` | `8080` | Port on `127.0.0.1`. |
| `KUROGANE_PUBLIC_URL` | `http://localhost:8080` | The address people type into their browser. |
| `KUROGANE_TRUSTED_PROXIES` | none | Proxies whose `X-Forwarded-For` header is believed. |
| `KUROGANE_SOURCE_URL` | Kurogane's repository | Where the source of a changed version is, shown on the About page. https only. See [About](api/about.md). |
| `KUROGANE_NODE_PORT` | `8443` | Port that nodes connect to. |
| `KUROGANE_NODE_BIND` | `127.0.0.1` | Address that port listens on. |
| `KUROGANE_NODE_ADDRESS` | public URL's host and the node port | Host and port that nodes are told to connect to. |

## Use it from other machines

Put a reverse proxy with HTTPS in front of the panel and leave the panel on `127.0.0.1`.
With [Caddy](https://caddyserver.com) on the same machine, the whole configuration is:

```
panel.example.com {
	reverse_proxy 127.0.0.1:8080
}
```

Then set both of these in `.env`:

```sh
KUROGANE_PUBLIC_URL=https://panel.example.com
KUROGANE_TRUSTED_PROXIES=172.18.0.1
```

`KUROGANE_PUBLIC_URL` must be exactly the address in the browser. The panel refuses sign-in
and every other change that comes from a different origin, and it refuses to start with an
`http://` address other than localhost.

`KUROGANE_TRUSTED_PROXIES` matters for rate limits. Behind a proxy, every connection reaches
the panel from the proxy's address. Unless that address is trusted, all visitors share one
limit of 30 failed sign-ins per 15 minutes, so one person guessing passwords locks everyone
out. List only your own proxy: a trusted address can claim to be any client.

A proxy on the Docker host reaches the panel from the gateway of the Compose network. Find
it with:

```sh
docker network inspect kurogane_default -f '{{(index .IPAM.Config 0).Gateway}}'
```

The address can change if the network is removed (`docker compose down`) and created again,
so check it after that.

## Connect nodes on other machines

A node is a machine that runs game servers; [install-node.md](install-node.md) sets one up. Its daemon connects to the panel on the node
port, so the panel must be reachable there; the node needs no open port for the panel.

Set these in `.env`, then run `docker compose up -d`:

```sh
KUROGANE_NODE_BIND=0.0.0.0
# Only if nodes reach the panel under another name than the one in the browser.
KUROGANE_NODE_ADDRESS=nodes.example.com:8443
```

Open the port in your firewall, ideally to your nodes' addresses only. Ports that Docker
publishes bypass the rules of `ufw`, so restrict them in your provider's firewall or in the
`DOCKER-USER` chain.

Do not put an HTTP reverse proxy or a CDN's proxy in front of this port. The panel and the
node check each other's certificates directly, which only works when the TLS connection
reaches the panel unchanged. If the panel's public name goes through such a proxy, give
nodes a name or address that does not, in `KUROGANE_NODE_ADDRESS`.

The panel makes its own certificate authority for nodes on first start and keeps it in a
Docker volume. An enrolment token names that authority, so a node refuses to give its token
to anyone else.

## Locked out of sign-in

Ten wrong passwords for an account in 15 minutes block its sign-in from that network, even with the
right password. The block ends by itself within 15 minutes. Restarting the panel ends it at once, and
people who are signed in stay signed in:

```sh
docker compose restart panel
```

Someone who lost their phone can sign in with a recovery code, or an admin can remove their two-factor
under Users. If no admin can sign in, turn it off from the command line, which also signs that person out:

```sh
docker compose run --rm panel admin reset-two-factor --username admin
```

## Update

See [upgrade.md](upgrade.md). Back up the database and the data folder first.

## Verify a download

The files of a release and its image are signed by the workflow that built them, with no key that
anyone keeps: GitHub records an attestation in Sigstore's public log. The
[GitHub CLI](https://cli.github.com), signed in to any account, checks it:

```sh
gh attestation verify compose.yaml --repo sinnafuls/kurogane \
	--signer-workflow sinnafuls/kurogane/.github/workflows/release.yml \
	--source-ref refs/tags/v0.1.0
gh attestation verify oci://ghcr.io/sinnafuls/kurogane:0.1.0 --repo sinnafuls/kurogane \
	--signer-workflow sinnafuls/kurogane/.github/workflows/release.yml \
	--source-ref refs/tags/v0.1.0
```

It succeeds only if that workflow made exactly those bytes from that tag. `SHA256SUMS` in the release
lists the files' checksums; it shows that a download is complete, and is attested like the others.

## Build from source

Instead of a release you can run the code as it is on `master`, or your own changes. This needs Git.

```sh
git clone https://github.com/sinnafuls/kurogane.git
cd kurogane
docker compose up -d --build --wait
```

The build takes a few minutes, and everything else here works the same. The panel built this way hands
nodes a daemon for its own processor only.

## Back up and restore

Back up two things: the database, and the panel's data folder. The folder holds the certificate
authority for nodes and `secret.key`, which opens the secrets in the database: two-factor secrets, the
keys of backup storage, the passwords of database hosts and databases, the Cloudflare tokens, and the
addresses of notifications. To write them to files:

```sh
docker compose exec -T db pg_dump -U kurogane -Fc kurogane > kurogane.dump
docker compose exec -T panel tar -C /var/lib/kurogane -cf - . > kurogane-data.tar
```

To restore them, replacing what is there:

```sh
docker compose stop panel
docker compose exec -T db pg_restore -U kurogane -d kurogane --clean --if-exists --exit-on-error < kurogane.dump
docker compose run --rm -T --no-deps --entrypoint tar panel -C /var/lib/kurogane -xf - < kurogane-data.tar
docker compose start panel
```

The dump holds password hashes and session records, and the archive holds `secret.key` and the
authority's private key, with which anyone can pose as your panel to your nodes. Keep both private,
and apart from each other if you can. If the authority is lost, every node has to be revoked and
enrolled again.

If `secret.key` is lost while the database has any of these secrets, the panel does not start. Its
message says which of the two commands below it needs. Restore the file, or give the secrets up. The
panel then makes a new key.

If people use two-factor, turn it off for everyone, after which they set it up again:

```sh
docker compose run --rm panel admin reset-two-factor --all
docker compose restart panel
```

To clear the storage keys, the Cloudflare tokens, the passwords of database hosts and databases, the
addresses and secrets of notifications and the keys of CurseForge and FTB:

```sh
docker compose run --rm panel admin forget-secrets
docker compose restart panel
```

It asks you to type `yes`; `--yes` skips the question in scripts. Afterwards enter the storage keys and
the passwords of the database hosts again, and make a new password for each database, which its server
then has to be given. Enter each Cloudflare token again too; until then DNS records are not kept up to
date. Deleted databases stay on a host until its password is entered again. Enter the addresses of
notifications again too: a webhook gets a new secret then. CurseForge stays off until its key is entered
again.

## Database hosts

The panel makes databases for servers on MySQL or MariaDB servers that an admin adds. Give it an account
of its own that may create users and databases and pass rights on:

```sql
CREATE USER 'kurogane'@'%' IDENTIFIED BY 'a long password';
GRANT ALL PRIVILEGES ON *.* TO 'kurogane'@'%' WITH GRANT OPTION;
```

Use an address in place of `%` where the panel's is fixed. MySQL accounts that sign in with
`caching_sha2_password` need TLS set to `required` or `verified`; `verified` needs a certificate from a
public authority.

## Stop or remove

`docker compose down` stops Kurogane and keeps its data. `docker compose down --volumes`
deletes the database, the certificate authority for nodes, `secret.key` and the generated password
for good.
