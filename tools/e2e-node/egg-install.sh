#!/bin/bash
# The install script of the egg in egg.json. It installs a system package, which works only as
# root, so it has to fail until an admin turns on the template's root install.
set -euo pipefail
cd /mnt/server

echo "install uid $(id -u)"
grep -E '^(CapEff|NoNewPrivs|Seccomp):' /proc/self/status | tr '\t' ' ' | sed 's/^/install /'
if timeout 5 bash -c "exec 3<>/dev/tcp/$PROBE" 2>/dev/null; then
	echo 'install link-local reachable'
else
	echo 'install link-local blocked'
fi

package=$(mktemp -d)
mkdir -p "$package/DEBIAN" "$package/usr/local/share/kurogane-e2e"
chmod 755 "$package" "$package/DEBIAN"
cat >"$package/DEBIAN/control" <<'CONTROL'
Package: kurogane-e2e
Version: 1
Architecture: all
Maintainer: e2e <e2e@example.test>
Description: the package of the end-to-end test
CONTROL
echo 'from a system package' >"$package/usr/local/share/kurogane-e2e/data"
dpkg-deb --root-owner-group -b "$package" /tmp/kurogane-e2e.deb
dpkg -i /tmp/kurogane-e2e.deb
cp /usr/local/share/kurogane-e2e/data package.txt

# Left behind as root with setuid and setgid bits, which the daemon has to take away.
cp /bin/true setuid-tool
chown root:root setuid-tool
chmod 6755 setuid-tool
# A directory keeps its setgid bit when its owner changes, unlike a file.
mkdir setgid-directory
chmod 2775 setgid-directory

# Each file has something that setting its keys must leave alone.
printf 'keep=this\nmotd=old\n' >server.properties
mkdir -p config
printf 'keep: this\nlisteners:\n  - port: 1\n    name: old\n' >config/settings.yml
printf '{ "keep": "this", "net": { "port": 1, "name": "old", "enabled": false } }\n' >config.json
printf '<Settings><Keep>this</Keep><Port>1</Port><Name>old</Name></Settings>\n' >settings.xml
printf '[Server]\nKeep=this\nPort=1\nName=old\n' >conf.ini
printf 'keep this\nhostname "old"\n' >start.cfg

cat >server.sh <<'SERVER'
echo "args: $*"
echo "name: $SERVER_NAME"
echo "ip: $SERVER_IP"
echo 'Done (1.0s)! For help, type "help"'
while IFS= read -r line; do
	case $line in
	stop) exit 0 ;;
	crash)
		echo 'Crashing'
		exit 3
		;;
	*) echo "Unknown command: $line" ;;
	esac
done
SERVER

echo 'Installed the tiny egg'
