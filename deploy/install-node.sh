#!/usr/bin/env bash
# Makes this machine a node of a Kurogane panel: installs the daemon, Akagane, and its service,
# enrols it and starts it. See docs/install-node.md.
#
#   sudo bash install-node.sh --panel HOST:PORT [--install-docker] [--version VERSION]
#   sudo bash install-node.sh --panel HOST:PORT --binary PATH [--unit PATH]
#
# The enrolment token is asked for, or read from standard input. It is never an argument, which
# others on the machine could read. Running it again is safe: an enrolled node is not enrolled
# again, and gets the daemon of the given version.
set -euo pipefail
umask 022

# Set by the release that this script is attached to.
version=

repository=sinnafuls/kurogane
program=/usr/local/bin/akagane
unit_file=/etc/systemd/system/akagane.service
# The oldest Docker API the daemon speaks.
docker_api=1.57

die() {
	printf 'install-node: %s\n' "$*" >&2
	exit 1
}
say() { printf '== %s\n' "$*"; }

usage() {
	cat <<'EOF'
usage: sudo bash install-node.sh [options]

  --panel HOST:PORT    the panel's node address, shown with the enrolment token
  --version VERSION    the release to install, such as 0.1.0
  --install-docker     install Docker Engine from Docker's repository if it is missing
  --binary PATH        install this daemon instead of downloading one
  --unit PATH          with --binary: the service file, else akagane.service beside this script
EOF
}

# What installs Docker here, shown when it is missing and run with --install-docker.
docker_commands() {
	cat <<EOF
apt-get -o DPkg::Lock::Timeout=300 update
apt-get -o DPkg::Lock::Timeout=300 install -y ca-certificates curl
install -m 0755 -d /etc/apt/keyrings
curl --proto '=https' -fsSL https://download.docker.com/linux/$os_id/gpg -o /etc/apt/keyrings/docker.asc
chmod a+r /etc/apt/keyrings/docker.asc
echo "deb [arch=\$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/docker.asc] https://download.docker.com/linux/$os_id $os_codename stable" >/etc/apt/sources.list.d/docker.list
apt-get -o DPkg::Lock::Timeout=300 update
apt-get -o DPkg::Lock::Timeout=300 install -y docker-ce docker-ce-cli containerd.io
systemctl enable --now docker
EOF
}

check_machine() {
	[[ $(id -u) == 0 ]] || die 'run it as root: sudo bash install-node.sh ...'
	local release
	# shellcheck source=/dev/null
	release=$(. /etc/os-release && echo "${ID:-} ${VERSION_ID:-} ${VERSION_CODENAME:-}")
	read -r os_id os_version os_codename <<<"$release"
	case "$os_id $os_version" in
	'debian 12' | 'debian 13' | 'ubuntu 22.04' | 'ubuntu 24.04') ;;
	*) die "this is $os_id $os_version; only Debian 12 and 13 and Ubuntu 22.04 and 24.04 are supported. See docs/install-node.md to install by hand." ;;
	esac
	arch=$(uname -m)
	[[ $arch == x86_64 || $arch == aarch64 ]] ||
		die "this processor is $arch; there are builds for x86_64 and aarch64 only"
	[[ -d /run/systemd/system ]] || die 'systemd is not running here, and the daemon is run by it'
}

check_docker() {
	if ! command -v docker >/dev/null; then
		if [[ -z $install_docker ]]; then
			die "Docker is not installed. Run this again with --install-docker, or install it with
these commands, as root:

$(docker_commands)"
		fi
		say 'installing Docker'
		# Nothing here may read the standard input, which can hold the token.
		DEBIAN_FRONTEND=noninteractive bash -euo pipefail -c "$(docker_commands)" </dev/null ||
			die 'installing Docker failed; the lines above say why'
	fi
	local api
	api=$(docker version --format '{{.Server.APIVersion}}' 2>/dev/null) ||
		die 'Docker is installed but does not answer. Start it: sudo systemctl enable --now docker'
	[[ $(printf '%s\n%s\n' "$docker_api" "$api" | sort -V | head -n 1) == "$docker_api" ]] ||
		die "this Docker speaks API $api, and the daemon needs $docker_api or newer. Install the
current Docker Engine: https://docs.docker.com/engine/install/$os_id/
Debian's and Ubuntu's own package, docker.io, has to be removed first."
	command -v iptables >/dev/null || die 'iptables is missing: sudo apt-get install iptables'
}

download() { # name; into the working directory
	curl --proto '=https' --tlsv1.2 -fsSL --retry 3 -o "$work/$1" "$release_url/$1" ||
		die "could not download $release_url/$1"
}

# Puts the daemon and the service file in the working directory.
fetch() {
	if [[ -n $binary ]]; then
		cp -- "$binary" "$work/akagane"
		cp -- "$unit" "$work/akagane.service"
		return
	fi
	release_url=https://github.com/$repository/releases/download/v$version
	say "downloading Kurogane $version for $arch"
	local name
	for name in "akagane-$arch" akagane.service SHA256SUMS; do
		download "$name"
	done
	for name in "akagane-$arch" akagane.service; do
		(cd "$work" && grep -E "^[0-9a-f]{64}  ${name//./\\.}\$" SHA256SUMS | sha256sum -c --quiet -) ||
			die "$name does not have the SHA-256 that the release lists"
	done
	attest "akagane-$arch" akagane.service
	mv "$work/akagane-$arch" "$work/akagane"
}

# Checks that the release workflow of this version's tag made the files, when `gh` can tell.
attest() {
	if ! command -v gh >/dev/null; then
		echo 'note: gh is not installed, so the attestations were not checked'
	elif ! gh attestation --help >/dev/null 2>&1 || ! gh auth token >/dev/null 2>&1; then
		echo 'WARNING: the attestations were not checked: this gh is too old, or not signed in as root'
	else
		local name
		for name in "$@"; do
			gh attestation verify "$work/$name" --repo "$repository" \
				--signer-workflow "$repository/.github/workflows/release.yml" \
				--source-ref "refs/tags/v$version" >/dev/null ||
				die "the attestation of $name could not be verified, so nothing was installed"
		done
		say 'attestations verified'
	fi
}

read_token() {
	if [[ -t 0 ]]; then
		read -rsp 'Enrolment token (from the panel, not shown): ' token
		echo
	else
		read -r token || true
	fi
	[[ -n $token ]] || die 'no enrolment token. Create the node in the panel and give its token.'
}

enrol() {
	read_token
	local made=
	[[ -e $data_dir ]] || made=yes
	say "enrolling with the panel at $panel"
	if ! printf '%s\n' "$token" |
		AKAGANE_DATA_DIR=$data_dir "$staged" enroll --panel "$panel" --token-stdin; then
		[[ -z $made ]] || rm -rf -- "$data_dir"
		die 'enrolment failed, so nothing was installed'
	fi
}

# Removes what was staged and, unless both files are in place, puts back what was there.
finish() {
	local status=$?
	if [[ -n $replacing ]]; then
		local file
		for file in "$program" "$unit_file"; do
			if [[ -e $work/before/${file##*/} ]]; then
				cp -p "$work/before/${file##*/}" "$file"
			else
				rm -f "$file"
			fi
		done
		systemctl daemon-reload || true
	fi
	rm -rf -- "$work"
	rm -f -- "$staged"
	exit "$status"
}

install_files() {
	mkdir "$work/before"
	[[ ! -e $program ]] || cp -p "$program" "$work/before/akagane"
	[[ ! -e $unit_file ]] || cp -p "$unit_file" "$work/before/akagane.service"
	replacing=yes
	# A rename, so that a program that runs can be replaced.
	mv -f "$staged" "$program"
	install -m 0644 "$work/akagane.service" "$unit_file"
	systemctl daemon-reload
	systemctl enable --quiet akagane
	replacing=
}

welcomed() { [[ -s $data_dir/welcomed ]]; }

start() {
	say 'starting the service'
	# The daemon writes it again once the panel has welcomed it.
	rm -f -- "$data_dir/welcomed"
	systemctl restart akagane ||
		die 'the service did not start; see journalctl -u akagane'
	local waited
	for waited in $(seq 60); do
		if welcomed; then
			say "done: the panel has welcomed this node ($("$program" --version))"
			return
		fi
		sleep 1
	done
	die "the daemon is installed and enrolled, but the panel has not welcomed it in $waited s.
See journalctl -u akagane; it keeps trying. This script can be run again."
}

main() {
	panel='' binary='' unit='' install_docker=''
	while (($#)); do
		case $1 in
		--panel | --version | --binary | --unit)
			(($# > 1)) || die "$1 needs a value"
			declare -g "${1#--}=$2"
			shift 2
			;;
		--install-docker)
			install_docker=yes
			shift
			;;
		-h | --help)
			usage
			return
			;;
		*) die "unknown option: $1 (the token is never an option; see --help)" ;;
		esac
	done

	check_machine
	if [[ -n $binary ]]; then
		[[ -f $binary ]] || die "there is no file $binary"
		unit=${unit:-$(dirname -- "${BASH_SOURCE[0]}")/akagane.service}
		[[ -f $unit ]] || die "there is no service file $unit; give it with --unit"
	else
		[[ -z $unit ]] || die '--unit goes with --binary'
		version=${version#v}
		[[ -n $version ]] || die 'say which release with --version, or use the script of a release'
		[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ ]] ||
			die "'$version' is not a version"
		command -v curl >/dev/null ||
			die 'curl is missing: sudo apt-get update && sudo apt-get install -y curl ca-certificates'
	fi

	data_dir=/var/lib/akagane
	if [[ -f /etc/akagane/akagane.env ]]; then
		local set_to
		set_to=$(sed -n 's/^AKAGANE_DATA_DIR=//p' /etc/akagane/akagane.env | tail -n 1 | tr -d "\"'\r")
		data_dir=${set_to:-$data_dir}
	fi
	enrolled=
	[[ ! -e $data_dir/identity && ! -e $data_dir/node.crt ]] || enrolled=yes
	if [[ -z $enrolled && -z $panel ]]; then
		[[ -t 0 ]] || die 'give the panel'\''s node address with --panel HOST:PORT'
		read -rp "The panel's node address (HOST:PORT): " panel
		[[ -n $panel ]] || die 'no panel address'
	fi

	check_docker

	work=$(mktemp -d)
	# Beside the program, where it can be run and then renamed into place.
	staged=$program.install
	replacing=
	trap finish EXIT
	trap 'exit 130' INT TERM

	fetch
	install -m 0755 "$work/akagane" "$staged"
	[[ $("$staged" --version 2>/dev/null) == 'akagane '* ]] ||
		die 'that daemon does not run on this machine, so nothing was installed'

	if [[ -n $enrolled ]]; then
		say "this node is enrolled already, so it keeps its identity in $data_dir"
	else
		enrol
	fi
	install_files
	start
}

main "$@"
