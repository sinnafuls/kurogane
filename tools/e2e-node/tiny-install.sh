#!/bin/bash
# Installs the tiny game server of `tools/e2e-node.sh --fast`. The install container and the
# server both report how they are confined, which the script reads from the console.
set -euo pipefail
cd /mnt/server

cat >report.sh <<'REPORT'
confinement() {
	echo "$1 uid $(id -u)"
	grep -E '^(CapEff|NoNewPrivs|Seccomp):' /proc/self/status | tr '\t' ' ' | sed "s/^/$1 /"
	# A user that is not root cannot write to / either way, so read how it is mounted.
	if grep -qE '^[^ ]+ / [^ ]+ ro[, ]' /proc/mounts; then
		echo "$1 rootfs read-only"
	else
		echo "$1 rootfs writable"
	fi
	if (: >/tmp/probe) 2>/dev/null; then echo "$1 tmp writable"; else echo "$1 tmp read-only"; fi
}
REPORT

cat >server.sh <<'SERVER'
. ./report.sh
confinement server
(
	i=0
	while :; do
		i=$((i + 1))
		echo "tick $i"
		sleep 1
	done
) &
ticker=$!
echo 'Done (1.0s)! For help, type "help"'
hung=
while IFS= read -r line; do
	case $line in
	stop)
		if [ -z "$hung" ]; then
			echo 'Stopping server'
			kill "$ticker"
			exit 0
		fi
		echo 'Not stopping'
		;;
	list) echo 'There are 0 of a max of 20 players online:' ;;
	refill)
		echo 'Refilling'
		# Fills the folder faster than it can be emptied, and makes it again when it is gone.
		(
			mkdir -p refill
			i=0
			while :; do
				i=$((i + 1))
				true >"refill/$i" 2>/dev/null || mkdir -p refill 2>/dev/null
			done
		) &
		;;
	'say '*) echo "[Server] ${line#say }" ;;
	hang)
		hung=1
		echo 'Ignoring stop from now on'
		;;
	crash)
		echo 'Crashing'
		kill "$ticker"
		exit 3
		;;
	oom)
		echo 'Eating memory'
		# The shell itself grows until the kernel kills it. It prints nothing while it does, so
		# that nothing can fill the node's disk through the container's log.
		x=x
		while :; do x=$x$x; done
		;;
	*) echo "Unknown or incomplete command: $line" ;;
	esac
done
SERVER

. ./report.sh
confinement install
echo 'Installed the tiny server'
