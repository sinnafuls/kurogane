#!/bin/bash
# Downloads Fabric's server launcher for MINECRAFT_VERSION and LOADER_VERSION. Fabric publishes no hash of it. The launcher
# fetches Minecraft and the loader when it first starts.
set -euo pipefail
cd /mnt/server

if [[ ! $MINECRAFT_VERSION =~ ^[0-9]+(\.[0-9]+)+$ ]]; then
	echo "'$MINECRAFT_VERSION' is not a Minecraft version, such as 26.3"
	exit 1
fi
loader=${LOADER_VERSION:-}
if [[ -n $loader && ! $loader =~ ^[0-9]+(\.[0-9]+)+([-+][0-9A-Za-z.+-]+)?$ ]]; then
	echo "'$loader' is not a version of the loader"
	exit 1
fi
agent='kurogane (https://github.com/sinnafuls/kurogane)'
# https only, redirects included.
fetch=(curl -fsSL --proto '=https' --proto-redir '=https' --retry 3 -A "$agent")
# A list: at most 10 MiB in a minute.
list() { "${fetch[@]}" --max-time 60 --max-filesize 10485760 "$1"; }
# A file: at most 256 MiB in 5 minutes.
file() { "${fetch[@]}" --max-time 300 --max-filesize 268435456 -o "$2" "$1"; }
meta=https://meta.fabricmc.net/v2/versions

# Both lists are newest first.
if [[ -z $loader ]]; then
	if ! loaders=$(list "$meta/loader/$MINECRAFT_VERSION" | tr -d ' \n'); then
		echo "Could not get Fabric's loaders for Minecraft $MINECRAFT_VERSION. Check that the version exists."
		exit 1
	fi
	# Of each entry only the loader says whether it is stable before naming anything else.
	loader=$(grep -oE '"loader":\{[^}]*\}' <<<"$loaders" | grep '"stable":true' | grep -oE '"version":"[0-9A-Za-z.+-]+"' | sed -n 1p | cut -d'"' -f4 || true)
fi
installer=$(list "$meta/installer" | tr -d ' \n' | grep -oE '\{[^}]*"stable":true[^}]*\}' | sed -n 1p | grep -oE '"version":"[0-9A-Za-z.+-]+"' | cut -d'"' -f4 || true)
if [[ -z $loader || -z $installer ]]; then
	echo "Fabric has no loader for Minecraft $MINECRAFT_VERSION"
	exit 1
fi

echo "Downloading Fabric loader $loader"
if ! file "$meta/loader/$MINECRAFT_VERSION/$loader/$installer/server/jar" server.jar.new; then
	echo "Fabric has no server for Minecraft $MINECRAFT_VERSION with loader $loader"
	exit 1
fi
mv -f server.jar.new server.jar
echo "Installed Fabric $loader for Minecraft $MINECRAFT_VERSION"
