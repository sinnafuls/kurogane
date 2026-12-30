#!/bin/bash
# Downloads Mojang's server for MINECRAFT_VERSION and checks its hash.
set -euo pipefail
cd /mnt/server

if [[ ! $MINECRAFT_VERSION =~ ^[0-9]+(\.[0-9]+)+$ ]]; then
	echo "'$MINECRAFT_VERSION' is not a Minecraft version, such as 26.3"
	exit 1
fi
agent='kurogane (https://github.com/sinnafuls/kurogane)'
# https only, redirects included.
fetch=(curl -fsSL --proto '=https' --proto-redir '=https' --retry 3 -A "$agent")
# A list: at most 10 MiB in a minute.
list() { "${fetch[@]}" --max-time 60 --max-filesize 10485760 "$1"; }
# A file: at most 256 MiB in 5 minutes.
file() { "${fetch[@]}" --max-time 300 --max-filesize 268435456 -o "$2" "$1"; }
manifest=$(list https://piston-meta.mojang.com/mc/game/version_manifest_v2.json | tr -d ' \n')
about=$(grep -oE "https://piston-meta\.mojang\.com/v1/packages/[0-9a-f]{40}/${MINECRAFT_VERSION//./\\.}\.json" <<<"$manifest" | sed -n 1p || true)
if [[ -z $about ]]; then
	echo "Mojang has no version $MINECRAFT_VERSION"
	exit 1
fi
version=$(list "$about" | tr -d ' \n')
server=$(grep -oE '"server":\{"sha1":"[0-9a-f]{40}","size":[0-9]+,"url":"https://[A-Za-z0-9./_-]+/server\.jar"\}' <<<"$version" | sed -n 1p || true)
if [[ -z $server ]]; then
	echo "Mojang has no server for Minecraft $MINECRAFT_VERSION"
	exit 1
fi
sha1=$(cut -d'"' -f6 <<<"$server")
url=$(grep -oE 'https://[^"]+' <<<"$server")

echo "Downloading Minecraft $MINECRAFT_VERSION"
file "$url" server.jar.new
echo "$sha1  server.jar.new" | sha1sum -c -
mv -f server.jar.new server.jar
echo "Installed Minecraft $MINECRAFT_VERSION"
