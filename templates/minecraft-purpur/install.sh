#!/bin/bash
# Downloads the newest Purpur build for MINECRAFT_VERSION and checks its hash. Purpur publishes only MD5.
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
api=https://api.purpurmc.org/v2/purpur/$MINECRAFT_VERSION

if ! latest=$(list "$api/latest" | tr -d ' \n'); then
	echo "Could not get Purpur's build for Minecraft $MINECRAFT_VERSION. Check that the version exists."
	exit 1
fi
build=$(grep -oE '"build":"[0-9]+"' <<<"$latest" | sed -n 1p | cut -d'"' -f4 || true)
md5=$(grep -oE '"md5":"[0-9a-f]{32}"' <<<"$latest" | sed -n 1p | cut -d'"' -f4 || true)
if [[ -z $build || -z $md5 ]]; then
	echo "Purpur has no build for Minecraft $MINECRAFT_VERSION"
	exit 1
fi

echo "Downloading Purpur build $build"
file "$api/$build/download" server.jar.new
echo "$md5  server.jar.new" | md5sum -c -
mv -f server.jar.new server.jar
echo "Installed Purpur $MINECRAFT_VERSION build $build"
