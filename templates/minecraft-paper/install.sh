#!/bin/bash
# Downloads the newest stable Paper build for MINECRAFT_VERSION and checks its hash.
set -euo pipefail
cd /mnt/server

if [[ ! $MINECRAFT_VERSION =~ ^[0-9]+(\.[0-9]+)+$ ]]; then
	echo "'$MINECRAFT_VERSION' is not a Minecraft version, such as 26.3"
	exit 1
fi
agent='kurogane (https://github.com/sinnafuls/kurogane)'
api=https://fill.papermc.io/v3/projects/paper/versions/$MINECRAFT_VERSION/builds

if ! builds=$(curl -fsS --retry 3 -A "$agent" "$api?channel=STABLE"); then
	echo "Could not get Paper's builds for Minecraft $MINECRAFT_VERSION. Check that the version exists."
	exit 1
fi
# Newest first. The address holds the file's SHA-256, so one match gives both.
url=$(grep -oE 'https://fill-data\.papermc\.io/v1/objects/[0-9a-f]{64}/paper-[^"/]+\.jar' <<<"$builds" | sed -n 1p || true)
if [[ -z $url ]]; then
	echo "Paper has no stable build for Minecraft $MINECRAFT_VERSION yet"
	exit 1
fi

echo "Downloading ${url##*/}"
curl -fsSL --retry 3 -A "$agent" -o server.jar.new "$url"
echo "$(cut -d/ -f6 <<<"$url")  server.jar.new" | sha256sum -c -
mv server.jar.new server.jar
echo "Installed ${url##*/}"
