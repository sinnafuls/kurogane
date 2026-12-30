#!/bin/bash
# Downloads Quilt's installer, checks its hash, and has it set up Minecraft and the loader. The installer writes
# quilt-server-launch.jar, which starts Mojang's server.jar.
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
meta=https://meta.quiltmc.org/v3/versions

if [[ -z $loader ]]; then
	if ! loaders=$(list "$meta/loader/$MINECRAFT_VERSION" | tr -d ' \n'); then
		echo "Could not get Quilt's loaders for Minecraft $MINECRAFT_VERSION. Check that the version exists."
		exit 1
	fi
	# A release has nothing but numbers. The list is in no particular order.
	loader=$(grep -oE '"maven":"org\.quiltmc:quilt-loader:[0-9.]+"' <<<"$loaders" | cut -d: -f4 | tr -d '"' | sort -V | tail -n 1 || true)
	if [[ -z $loader ]]; then
		echo "Quilt has no loader for Minecraft $MINECRAFT_VERSION"
		exit 1
	fi
fi
installers=$(list "$meta/installer" | tr -d ' \n')
url=$(grep -oE 'https://maven\.quiltmc\.org/[A-Za-z0-9./_-]+/quilt-installer-[0-9.]+\.jar' <<<"$installers" | sed -n 1p || true)
sha256=$(grep -oE '"sha256":"[0-9a-f]{64}"' <<<"$installers" | sed -n 1p | cut -d'"' -f4 || true)
if [[ -z $url || -z $sha256 ]]; then
	echo "Could not read Quilt's list of installers"
	exit 1
fi

file "$url" quilt-installer.jar
echo "$sha256  quilt-installer.jar" | sha256sum -c -
rm -f quilt-server-launch.jar
java -jar quilt-installer.jar install server "$MINECRAFT_VERSION" "$loader" --download-server --install-dir=/mnt/server
rm -f quilt-installer.jar
if [[ ! -f quilt-server-launch.jar || ! -f server.jar ]]; then
	echo "Quilt's installer did not set up a server"
	exit 1
fi
echo "Installed Quilt $loader for Minecraft $MINECRAFT_VERSION"
