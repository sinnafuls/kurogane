# Installing Kurogane

You need Docker Engine 25 or newer with a current Compose plugin, and Git.

## Start

```sh
git clone https://github.com/sinnafuls/kurogane.git
cd kurogane
docker compose up -d --wait
```

The first start builds the panel, which takes a few minutes. It also generates a database
password and keeps it in a Docker volume; there is nothing to configure. The panel listens
on <http://localhost:8080>, on this machine only.

## Create the first admin

```sh
docker compose exec panel kurogane admin create --username admin --email you@example.com
```

It asks for a password of at least 12 characters, twice. Then open
<http://localhost:8080> and sign in.

If Kurogane runs on a server without a browser, forward the port over SSH from your own
computer (`ssh -L 8080:localhost:8080 you@server`) and open the same address.

## Settings

Copy `.env.example` to `.env`, uncomment what you need, and run `docker compose up -d`.

| Setting | Default | Meaning |
| --- | --- | --- |
| `KUROGANE_PORT` | `8080` | Port on `127.0.0.1`. |
| `KUROGANE_PUBLIC_URL` | `http://localhost:8080` | The address people type into their browser. |
| `KUROGANE_TRUSTED_PROXIES` | none | Proxies whose `X-Forwarded-For` header is believed. |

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

## Locked out of sign-in

Ten wrong passwords in 15 minutes block an account's sign-in, even with the right password. The
block ends by itself within 15 minutes. Restarting the panel ends it at once, and people who are
signed in stay signed in:

```sh
docker compose restart panel
```

## Update

Back up the database first, then:

```sh
git pull
docker compose up -d --build --wait
```

The panel applies database migrations when it starts.

## Back up and restore

The database is the only thing to back up. To write it to a file:

```sh
docker compose exec -T db pg_dump -U kurogane -Fc kurogane > kurogane.dump
```

To restore it, replacing what is in the database:

```sh
docker compose stop panel
docker compose exec -T db pg_restore -U kurogane -d kurogane --clean --if-exists --exit-on-error < kurogane.dump
docker compose start panel
```

The dump holds password hashes and session records, so keep it private.

## Stop or remove

`docker compose down` stops Kurogane and keeps its data. `docker compose down --volumes`
deletes the database and the generated password for good.
