#!/bin/bash
# Downloads NeoForge's installer, checks its hash, and runs it.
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
maven=https://maven.neoforged.net

if [[ $MINECRAFT_VERSION == 1.20.1 ]]; then
	# The first releases still went by Forge's name.
	artifact=forge
	pattern='1\.20\.1-47\.[0-9.]+'
elif [[ $MINECRAFT_VERSION =~ ^1\.([0-9]+)(\.([0-9]+))?$ ]]; then
	# 21.1.x is for 1.21.1, and 21.0.x for 1.21.
	artifact=neoforge
	pattern="${BASH_REMATCH[1]}\\.${BASH_REMATCH[3]:-0}\\.[0-9]+(-beta)?"
elif [[ $MINECRAFT_VERSION =~ ^([0-9]+)\.([0-9]+)(\.([0-9]+))?$ ]]; then
	# 26.1.2.x is for 26.1.2, and 26.1.0.x for 26.1.
	artifact=neoforge
	pattern="${BASH_REMATCH[1]}\\.${BASH_REMATCH[2]}\\.${BASH_REMATCH[4]:-0}\\.[0-9]+(-beta)?"
fi

versions=$(list "$maven/api/maven/versions/releases/net/neoforged/$artifact" | tr -d ' \n' | grep -oE '"[0-9A-Za-z.+-]+"' | tr -d '"' | grep -xE "$pattern" | sort -V || true)
if [[ -z $loader ]]; then
	# The newest that is not a beta, and else the newest.
	loader=$(grep -v -- -beta <<<"$versions" | tail -n 1 || true)
	loader=${loader:-$(tail -n 1 <<<"$versions")}
elif [[ $artifact == forge && $loader != 1.20.1-* ]]; then
	loader=1.20.1-$loader
fi
if [[ -z $loader ]] || ! grep -qxF -- "$loader" <<<"$versions"; then
	echo "NeoForge has no such version for Minecraft $MINECRAFT_VERSION"
	exit 1
fi

jar=$artifact-$loader-installer.jar
url=$maven/releases/net/neoforged/$artifact/$loader/$jar
echo "Downloading $jar"
file "$url" installer.jar
sha256=$(list "$url.sha256" | grep -oE '^[0-9a-f]{64}' || true)
echo "$sha256  installer.jar" | sha256sum -c -
rm -f unix_args.txt
java -jar installer.jar --installServer
rm -f installer.jar installer.jar.log
args=libraries/net/neoforged/$artifact/$loader/unix_args.txt
if [[ ! -f $args ]]; then
	echo "NeoForge's installer did not set up a server"
	exit 1
fi
cp -f "$args" unix_args.txt
touch user_jvm_args.txt
echo "Installed NeoForge $loader for Minecraft $MINECRAFT_VERSION"
