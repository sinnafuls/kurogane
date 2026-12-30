#!/bin/bash
# Downloads Forge's installer, checks its hash, and runs it. Versions before 1.8 are not supported.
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
site=https://files.minecraftforge.net/net/minecraftforge/forge
maven=https://maven.minecraftforge.net/net/minecraftforge/forge

if [[ $MINECRAFT_VERSION =~ ^1\.[0-7](\.|$) ]]; then
	echo "Forge for Minecraft 1.7.10 and older cannot be installed here. Choose 1.8 or newer."
	exit 1
fi
if [[ -z $loader ]]; then
	promos=$(list "$site/promotions_slim.json" | tr -d ' \n')
	# The recommended one, and else the latest.
	for channel in recommended latest; do
		loader=$(grep -oE "\"${MINECRAFT_VERSION//./\\.}-$channel\":\"[0-9.]+\"" <<<"$promos" | cut -d'"' -f4 || true)
		[[ -z $loader ]] || break
	done
	if [[ -z $loader ]]; then
		echo "Forge has no version for Minecraft $MINECRAFT_VERSION"
		exit 1
	fi
fi

# Versions of 1.8 and 1.9 may carry Minecraft's version twice.
full=$MINECRAFT_VERSION-$loader
if ! sha1=$(list "$maven/$full/forge-$full-installer.jar.sha1"); then
	full=$full-$MINECRAFT_VERSION
	if ! sha1=$(list "$maven/$full/forge-$full-installer.jar.sha1"); then
		echo "Forge has no version $loader for Minecraft $MINECRAFT_VERSION"
		exit 1
	fi
fi
echo "Downloading forge-$full-installer.jar"
file "$maven/$full/forge-$full-installer.jar" installer.jar
echo "${sha1:0:40}  installer.jar" | sha1sum -c -
rm -f launch.txt
java -jar installer.jar --installServer
rm -f installer.jar installer.jar.log

args=libraries/net/minecraftforge/forge/$full/unix_args.txt
if [[ -f $args ]]; then
	# 1.17 and newer.
	cp -f "$args" unix_args.txt
	echo '@user_jvm_args.txt @unix_args.txt' >launch.txt
	touch user_jvm_args.txt
else
	jar=
	for candidate in "forge-$full.jar" "forge-$full-universal.jar" "forge-$full-shim.jar"; do
		if [[ -f $candidate ]]; then
			jar=$candidate
			break
		fi
	done
	if [[ -z $jar ]]; then
		echo "Forge's installer did not set up a server"
		exit 1
	fi
	cp -f "$jar" server.jar
	echo '-jar server.jar' >launch.txt
fi
echo "Installed Forge $loader for Minecraft $MINECRAFT_VERSION"
