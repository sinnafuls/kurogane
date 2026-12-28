#!/bin/bash
# Installed as apt, apt-get and dpkg. Install scripts run without root, where the real programs
# refuse even what there is nothing to do for. This answers for them where the answer is known,
# and never says that a package is there when it is not. As root it only runs the real program.
tool=${0##*/}
real=/usr/bin/$tool
[[ $EUID != 0 ]] || exec "$real" "$@"

say() { echo "kurogane-installer: $*" >&2; }
hint="An admin can allow this template's install script to run as root, which lets it do this."

if [[ $tool == dpkg ]]; then
	[[ $# == 2 && $1 == --add-architecture ]] || exec "$real" "$@"
	for known in $("$real" --print-architecture) $("$real" --print-foreign-architectures); do
		if [[ $known == "$2" ]]; then
			say "the $2 architecture is already set up"
			exit 0
		fi
	done
	say "the $2 architecture is not set up in this installer image. $hint"
	exit 1
fi

all=("$@")
words=()
release=
while (($#)); do
	case $1 in
	--)
		shift
		words+=("$@")
		break
		;;
	--target-release=* | --default-release=*) release=${1#*=} ;;
	--target-release | --default-release) release=$2 && shift ;;
	--option | --config-file | --host-architecture) shift ;;
	--*) ;;
	-[oca]?*) ;;
	-t?*) release=${1#-t} ;;
	-*)
		# A group of letters whose last one takes the next word.
		if [[ $1 =~ ^-[a-zA-Z]*t$ ]]; then
			release=$2 && shift
		elif [[ $1 =~ ^-[a-zA-Z]*[oca]$ ]]; then
			shift
		fi
		;;
	*) words+=("$1") ;;
	esac
	shift
done
set -- "${words[@]}"
command=${1-}
(($# == 0)) || shift

nothing() {
	say "nothing to do for '$tool $command': the packages of this image are fixed"
	exit 0
}

case $command in
update | clean | autoclean) nothing ;;
autoremove)
	(($#)) || nothing
	exec "$real" "${all[@]}"
	;;
# With names, an upgrade asks for them like an install.
upgrade | full-upgrade | dist-upgrade) (($#)) || nothing ;;
install) ;;
*) exec "$real" "${all[@]}" ;;
esac

native=$(/usr/bin/dpkg --print-architecture)
have=$(dpkg-query -W -f '${db:Status-Status}\t${Package}\t${Architecture}\t${Version}\t${Provides}\n') || exit 100

# Whether a package, or one that provides it, is installed. An empty version is any version.
installed() { # name, architecture, version
	# Not through -v, which would read escapes. The "" keeps versions from being compared as numbers.
	name=$1 arch=$2 version=$3 awk -F '\t' '
		BEGIN { name = ENVIRON["name"] ""; arch = ENVIRON["arch"] ""; version = ENVIRON["version"] "" }
		$1 == "installed" && (arch == "any" || $3 == arch || $3 == "all") {
			if ($2 == name && (version == "" || $4 "" == version)) found = 1
			count = split($5, provided, /, */)
			for (i = 1; i <= count; i++) {
				split(provided[i], part, " ")
				sub(/:.*/, "", part[1])
				sub(/\)$/, "", part[3])
				if (part[1] == name && (version == "" || part[3] == version)) found = 1
			}
		}
		END { exit !found }' <<<"$have"
}

missing=0
for spec in "$@"; do
	name=$spec version= arch=$native
	if [[ $name == *=* ]]; then
		version=${name#*=}
		name=${name%%=*}
		# `name=` is not any version.
		[[ -n $version ]] || version='?'
	fi
	if [[ $name == *:* ]]; then
		arch=${name##*:}
		name=${name%:*}
		[[ $arch != native ]] || arch=$native
	fi
	if [[ $spec == [./]* ]]; then
		say "$spec is not in this installer image: a package file cannot be installed"
	elif [[ -n $release || $name == */* ]]; then
		say "$spec is asked for from a particular release, which this image cannot give"
	elif installed "$name" "$arch" "$version"; then
		continue
	elif [[ -n $version ]] && installed "$name" "$arch" ''; then
		say "$spec is not in this installer image, which has another version of $name"
	else
		say "$spec is not in this installer image"
	fi
	missing=1
done
if ((missing)); then
	say "$hint"
	exit 100
fi
say "everything asked for is already in this installer image"
