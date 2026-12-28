#!/bin/bash
# The wrapper's tests, run inside the image: tools/check.sh installer
# As an ordinary user they run with a read-only root, as installs do; as root they check that
# nothing is changed.
set -uo pipefail
failures=0

run() { # expected exit code, text the output must hold, command...
	local want=$1 text=$2 out code=0
	shift 2
	out=$("$@" 2>&1) || code=$?
	if [[ $code != "$want" || $out != *"$text"* ]]; then
		echo "FAIL: $* gave $code, not $want with '$text':"
		echo "$out"
		failures=$((failures + 1))
	fi
}

if [[ $EUID == 0 ]]; then
	run 0 'apt ' apt-get --version
	run 100 'Unable to locate package' apt-get install -s no-such-package
else
	for tool in apt apt-get; do
		run 0 'nothing to do' $tool update
		run 0 'nothing to do' $tool -y -qq upgrade
		run 0 'nothing to do' $tool full-upgrade -y
		run 0 'nothing to do' $tool dist-upgrade
		run 0 'nothing to do' $tool clean all
		run 0 'nothing to do' $tool autoremove --purge -y
		run 0 'already in' $tool install -y curl jq file
		run 0 'already in' $tool -y -o Dpkg::Use-Pty=0 install --no-install-recommends curl -qq
		run 0 'already in' $tool -oAcquire::Retries=3 -yqo Dpkg::Use-Pty=0 install -- curl
		run 100 'no-such-package is not in' $tool -oAcquire::Foo=alto install no-such-package
		run 100 'no-such-package is not in' $tool install -y curl no-such-package
		run 100 'run as root' $tool -y install make
		run 100 'make is not in' $tool upgrade make
		run 100 'curl- is not in' $tool install curl-
		run 100 'cur* is not in' $tool install 'cur*'
		run 100 './x.deb is not in this installer image: a package file' $tool install ./x.deb
		run 100 'is not in' $tool install ''
	done
	# Provided by another package, and renamed.
	run 0 'already in' apt-get install libcurl4 apt-transport-https awk
	version=$(dpkg-query -W -f '${Version}' curl)
	run 0 'already in' apt-get install "curl=$version"
	run 100 'another version of curl' apt-get install curl=0.1
	run 100 'another version of curl' apt-get install "curl=$version.1"
	run 100 'is not in' apt-get install curl=
	run 100 'particular release' apt-get install curl/bookworm
	run 100 'particular release' apt-get -t trixie-backports install curl
	run 100 'particular release' apt-get install -yt trixie-backports curl
	native=$(dpkg --print-architecture)
	run 0 'already in' apt-get install "curl:$native" curl:native curl:any
	run 100 'curl:s390x is not in' apt-get install curl:s390x
	# Everything listed, which is what the importer says an install can do without root.
	mapfile -t listed </usr/share/kurogane/packages.txt
	[[ $native == amd64 ]] || mapfile -t listed < <(printf '%s\n' "${listed[@]}" | grep -vE '^lib32|:i386$')
	run 0 'already in' apt-get install -y "${listed[@]}"
	if [[ $native == amd64 ]]; then
		run 0 'already set up' dpkg --add-architecture i386
		run 100 'curl:i386 is not in' apt-get install curl:i386
	fi
	run 1 'not set up' dpkg --add-architecture s390x
	# The rest goes to the real programs.
	run 0 'curl' dpkg -L curl
	run 0 'apt ' apt --version
	run 100 '' apt-get remove curl
	[[ $(id -u) != 0 && $(command -v apt) == /usr/local/bin/apt ]] || {
		echo 'FAIL: the wrapper is not first on PATH'
		failures=$((failures + 1))
	}
fi

((failures == 0)) || {
	echo "$failures failed"
	exit 1
}
echo "installer wrapper: passed as user $EUID"
