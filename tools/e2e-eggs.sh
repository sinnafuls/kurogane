#!/usr/bin/env bash
# Milestone 4 with community eggs: a panel, a daemon, Docker and ten game servers.
#
#   DATABASE_URL=postgres://… tools/e2e-eggs.sh [egg…]
#
# Imports the eggs of crates/kurogane-template/tests/eggs through the API, makes a server from
# each, installs it, waits until it runs, stops it and removes it, one at a time. A template is
# used as it was imported. Only where that fails and the importer said the script may need root
# is the root install turned on and tried again. An egg named in `extra_variables` is likewise
# tried with its defaults first. Every such change is listed at the end, and so is every server
# that had to be reinstalled because SteamCMD failed its first run.
# Debian eggs install in Kurogane's installer image, where apt succeeds for what the image holds.
# The importer says an egg may need root only if its script asks for something else. To try the
# image of this checkout, or before it is published, build it first:
#   docker build -t ghcr.io/sinnafuls/kurogane-installer:$(<deploy/installer/VERSION) deploy/installer
# Valheim is given a command of its own, without the output filter of the egg's, and has to stop
# with exit 0 and its world saved.
# E2E_EGGS_LOGS names a directory in which to keep what each install and server printed.
#
# Passes with all ten imported and eight running, or with every egg named running. It downloads
# several gigabytes and accepts the Minecraft EULA for servers it deletes again, so it is not
# for CI.
#
# Run it as root, which the daemon needs. DATABASE_URL names a PostgreSQL server where it may
# create a database. It removes only what it made, and leaves the images it pulled.
set -euo pipefail
cd "$(dirname "$0")/.."

eggs_dir=crates/kurogane-template/tests/eggs
eggs=(vanilla paper bungeecord nanolimbo mindustry necesse valheim terraria teeworlds openmp)
need_imports=10
need_running=8
if (($#)); then
	eggs=("$@")
	need_imports=$#
	need_running=$#
fi
for egg in "${eggs[@]}"; do
	[[ -f $eggs_dir/$egg.json ]] || {
		echo "no egg '$egg' in $eggs_dir" >&2
		exit 2
	}
done

. tools/e2e-node/common.sh

: "${DATABASE_URL:?set DATABASE_URL to a PostgreSQL server where a database may be created}"
for tool in cargo curl jq psql docker node iptables ip sha256sum python3; do
	command -v "$tool" >/dev/null || die "$tool is not installed"
done
[[ $(id -u) == 0 ]] || die 'run it as root: akagane run needs it'

http_port=${E2E_EGGS_HTTP_PORT:-8157}
grpc_port=${E2E_EGGS_GRPC_PORT:-8158}
sftp_port=${E2E_EGGS_SFTP_PORT:-8160}
game_port=${E2E_EGGS_GAME_PORT:-25660}
# The longest an install may take is what the importer gives a template, and a little more.
install_time=1900
start_time=900
memory=$((4 * 1024 * 1024 * 1024))
disk=$((20 * 1024 * 1024 * 1024))

run=${E2E_EGGS_PREFIX:-kurogane-eggs}-$$
set_up
logs=${E2E_EGGS_LOGS:-$work/logs}
mkdir -p "$logs"
# What a package manager, or the installer image in its place, says to a script that is refused.
apt_errors='are you root\?|superuser|Could not open lock file|List directory .* is missing|not in this installer image|not set up in this installer image'

step 'build'
tools/trim-target.sh
cargo build --locked -p kurogane -p akagane
target=$(realpath -m "${CARGO_TARGET_DIR:-target}")
kurogane=$target/debug/kurogane
akagane=$target/debug/akagane

step 'a panel, a node and its daemon'
! curl -s -m 2 "$url/api/v1/health" >/dev/null || die "something already answers on port $http_port"
psql "$DATABASE_URL" -v ON_ERROR_STOP=1 -qc "CREATE DATABASE $database"
database_made=yes
password=$(head -c 18 /dev/urandom | base64)
printf '%s\n' "$password" | DATABASE_URL=$database_url "$kurogane" admin create \
	--username e2e-admin --email e2e-admin@example.test --password-stdin >/dev/null
start_panel
cookie=$(sign_in e2e-admin "$password")
[[ -n $cookie ]] || die 'signing in gave no cookie'
# Admins must use two-factor sign-in.
set_up_two_factor "$password"
created=$(call 201 POST /admin/nodes '{"name":"e2e-node","public_address":"127.0.0.1"}')
node=$(jq -r .node.id <<<"$created")
token=$(jq -r .enrollment.token <<<"$created")
panel_address=$(jq -r .enrollment.panel_address <<<"$created")
call 201 POST "/admin/nodes/$node/allocations" \
	"{\"ip\":\"127.0.0.1\",\"ports\":\"$game_port-$((game_port + 1))\"}" >/dev/null
enroll "$work/daemon"
start_daemon
ok 'the node is online'

# What went wrong last.
why=

# What a person has to type to make a server of this template: the EULA, and every value that
# is required and has no default.
variables_of() { # TemplateDetails
	jq -c '[.template.variables[]
		| if .key == "EULA" then {key, value: "true"}
		  elif .default == "" and (.optional | not) then {key, value: "e2e-Passw0rd"}
		  else empty end] | from_entries' <<<"$1"
}

job_ends() { # job, seconds; succeeds if the job did
	local deadline=$((SECONDS + $2)) reply status
	while :; do
		reply=$(get "/jobs/$1") || {
			why='the job cannot be read'
			return 1
		}
		status=$(jq -r .status <<<"$reply")
		case $status in
		succeeded) return 0 ;;
		failed)
			why="failed: $(jq -r .error <<<"$reply")"
			return 1
			;;
		esac
		((SECONDS < deadline)) || {
			why="still $status after $2 s"
			return 1
		}
		kill -0 "$daemon_pid" 2>/dev/null || die 'the daemon exited'
		kill -0 "$panel_pid" 2>/dev/null || die 'the panel exited'
		sleep 2
	done
}

# What an egg cannot run without and does not set itself.
extra_variables() { # egg
	case $1 in
	# Its images end at Java 21, and `latest` is a Paper that needs Java 25.
	paper) echo '{"MINECRAFT_VERSION":"1.21.11"}' ;;
	*) echo '{}' ;;
	esac
}

state_of_server() { get "/servers/$server" | jq -r .status.state; }

problem_of_server() { get "/servers/$server" | jq -r '.status.problem // empty'; }

# Waits until the server runs, and stays running for 10 s. A third crash ends the wait, and so
# do two minutes offline, after which nothing is going to start it.
comes_up() {
	local deadline=$((SECONDS + start_time)) state since last_crash='' crashes=0 offline_since=
	while :; do
		read -r state since <<<"$(get "/servers/$server" | jq -r '.status | "\(.state) \(.changed_at)"')"
		# Told apart by their time: a poll can miss the restart between two crashes.
		if [[ $state == crashed && $since != "$last_crash" ]]; then
			crashes=$((crashes + 1))
			last_crash=$since
		fi
		if [[ $state == running ]]; then
			sleep 10
			state=$(state_of_server)
			[[ $state != running ]] || return 0
		fi
		((crashes < 3)) || {
			why="crashed $crashes times"
			return 1
		}
		if [[ $state == offline ]]; then
			offline_since=${offline_since:-$SECONDS}
			((SECONDS - offline_since < 120)) || {
				why="stayed offline. $(problem_of_server)"
				return 1
			}
		else
			offline_since=
		fi
		((SECONDS < deadline)) || {
			why="still $state after $start_time s. $(problem_of_server)"
			return 1
		}
		sleep 2
	done
}

# The end of what the install and the server printed.
console_tail() { # lines
	console "$work/tail.jsonl" '' --for 3 || return 0
	jq -r 'select(.text) | "    \(.source): \(.text)"' "$work/tail.jsonl" | tail -n "$1"
}

stops() { # sets `stopped` and `stop_took`
	local from=$SECONDS code
	call 202 POST "/servers/$server/power" '{"action":"stop"}' >/dev/null || return 1
	until [[ $(state_of_server) == offline ]]; do
		# The importer gives a stop ten minutes.
		((SECONDS - from < 660)) || {
			stopped=no
			why='did not stop'
			return 1
		}
		sleep 2
	done
	stop_took=$((SECONDS - from))
	code=$(get "/servers/$server" | jq -r .status.exit_code)
	# 137 is what is left after the stop timeout.
	if [[ $code == 137 ]]; then stopped=killed; else stopped="exit $code"; fi
}

# Whether the egg is run with a command of the server's own and has to stop cleanly. Valheim's
# passes its output through `sed`, which the stop signal ends first, and the server then quits
# without saving. The importer says so, and an admin takes the filter out.
filters_output() { [[ $1 == valheim ]]; }

# Gives the server that command, starts it again and waits for its world.
with_own_command() {
	local command since from
	command=$(get "/servers/$server/startup" | jq -r .command)
	[[ $command == *' > >(sed'* ]] || die "the command of $egg filters nothing any more"
	call 200 PATCH "/servers/$server/startup" \
		"$(jq -nc --arg command "${command%' > >(sed'*}" '{$command}')" >/dev/null
	# Not a stop, which is what the egg's command cannot do.
	power kill
	wait_server offline 60
	since=$(date +%s.%N)
	power start
	comes_up || return 1
	from=$SECONDS
	# The ready line comes before the world is there.
	until docker logs --since "$since" "$(containers)" >"$work/world.log" 2>&1 &&
		grep -q 'Loading: Done' "$work/world.log"; do
		((SECONDS - from < 600)) || {
			why='the world was not loaded'
			return 1
		}
		sleep 5
	done
	sleep 10
}

# Stops the server, keeps what it printed meanwhile, and sets `saved` by whether the world was
# written after the signal.
stops_saving() { # name for the logs
	local id volume since
	id=$(containers)
	volume=$(docker inspect -f \
		'{{range .Mounts}}{{if eq .Destination "/home/container"}}{{.Source}}{{end}}{{end}}' "$id")
	E2E_COOKIE=$cookie E2E_ORIGIN=$origin node tools/e2e-node/console.mjs \
		"ws://127.0.0.1:$http_port/api/v1/servers/$server/ws" \
		--for 700 --timeout 760 >"$logs/$1.stop.jsonl" &
	log_pid=$!
	sleep 3
	touch "$work/signal"
	since=$(date +%s.%N)
	stops || true
	sleep 3
	stop_process "$log_pid"
	log_pid=
	docker logs --since "$since" "$id" >"$logs/$1.stop.docker.log" 2>&1 || true
	[[ -z $(find "$volume" -name '_main*.ok' -newer "$work/signal") ]] || saved=yes
}

remove_server() {
	local job files
	files=$(docker inspect -f '{{range .Mounts}}{{if eq .Type "bind"}}{{.Source}} {{end}}{{end}}' \
		$(containers) 2>/dev/null || true)
	job=$(call 202 DELETE "/servers/$server" "{\"name\":\"e2e-$egg\"}" | jq -r .job.id) ||
		die "the server of $egg cannot be deleted"
	job_ends "$job" 300 || die "deleting the server of $egg: $why"
	[[ -z $(containers) ]] || die "containers are left: $(containers)"
	for path in $files; do
		[[ ! -e $path || $path != *"$server"* ]] || die "files are left in $path"
	done
	server=
}

# Waits for an install job, keeping everything it prints in `install.jsonl`: the panel's own
# history of the console does not reach back that far.
install_ends() { # job
	local failed=0
	E2E_COOKIE=$cookie E2E_ORIGIN=$origin node tools/e2e-node/console.mjs \
		"ws://127.0.0.1:$http_port/api/v1/servers/$server/ws" \
		--for "$install_time" --timeout "$((install_time + 60))" >"$work/install.jsonl" &
	log_pid=$!
	job_ends "$1" "$install_time" || failed=1
	sleep 2
	stop_process "$log_pid"
	log_pid=
	# A file, not a pipe: `grep -q` stops reading early, which fails the whole pipeline.
	jq -r '.text // empty' "$work/install.jsonl" >"$work/install.txt" || true
	return "$failed"
}

# Installs a server that has been installed once again, and starts it.
reinstall_again() {
	local reply='' try
	# The panel starts a server after its first install, and only a stopped one is reinstalled.
	for try in $(seq 24); do
		call 202 POST "/servers/$server/power" '{"action":"stop"}' >/dev/null 2>&1 || true
		sleep 5
		reply=$(call 202 POST "/servers/$server/reinstall" "{\"name\":\"e2e-$egg\"}" 2>"$work/why") &&
			break
	done
	[[ -n $reply ]] || {
		why="cannot be reinstalled: $(<"$work/why")"
		return 1
	}
	install_ends "$(jq -r .job.id <<<"$reply")" || return 1
	# It was stopped above, so this asks for it to run again.
	call 202 POST "/servers/$server/power" '{"action":"start"}' >/dev/null 2>&1 || true
}

# Makes a server from a version of the template, installs and runs it, stops and removes it.
attempt() { # template ID, variables
	local body reply
	installed=no running=no stopped=- stop_took=- why= missing_configuration=no apt_refused=no saved=no
	body=$(jq -nc --arg name "e2e-$egg" --arg template "$1" --arg node "$node" \
		--argjson variables "$2" --argjson port "$game_port" --argjson memory "$memory" \
		--argjson disk "$disk" \
		'{$name, template_id: $template, node_id: $node, $port, $variables,
		  limits: {memory_bytes: $memory, cpu_percent: 400, disk_bytes: $disk}}')
	reply=$(call 202 POST /servers "$body" 2>"$work/why") || {
		why=$(<"$work/why")
		return 1
	}
	server=$(jq -r .server.id <<<"$reply")
	! install_ends "$(jq -r .job.id <<<"$reply")" || installed=yes
	cp "$work/install.jsonl" "$logs/$egg-$1.install.jsonl"
	if grep -qE "$apt_errors" "$work/install.txt"; then
		apt_refused=yes
		echo '  the install script was refused system packages:'
		grep -m 8 -E "$apt_errors|command not found" "$work/install.txt" | sed 's/^/    /'
	fi
	# SteamCMD's own fault on a first run: the script exits 0 without the game. A reinstall keeps
	# what SteamCMD wrote, and gets it.
	if [[ $installed == yes ]] && grep -q 'Missing configuration' "$work/install.txt"; then
		missing_configuration=yes
		echo "  SteamCMD said 'Missing configuration'; reinstalling"
		reinstall_again || installed=no
		cp "$work/install.jsonl" "$logs/$egg-$1.reinstall.jsonl"
	fi
	if [[ $installed == yes ]] && comes_up; then
		if ! filters_output "$egg"; then
			running=yes
			stops || true
		elif with_own_command; then
			running=yes
			stops_saving "$egg-$1"
		fi
	fi
	[[ $running == yes ]] || {
		echo "  $why"
		console_tail 25
	}
	console "$logs/$egg-$1.server.jsonl" '' --for 3 || true
	remove_server
	[[ $running == yes ]]
}

rows=()
changes=()
set_by_hand=()
reinstalls=()
unclean=()
imports=0
runs=0

for egg in "${eggs[@]}"; do
	step "$egg"
	imported=no counts=- installed=- running=- stopped=- notes=()
	templates=()

	body=$(jq -nc --rawfile egg "$eggs_dir/$egg.json" '{$egg}')
	if import=$(call 200 POST /admin/templates/import-egg "$body" 2>"$work/why"); then
		counts=$(jq -r '[.report[].outcome] as $all
			| ["converted", "review", "dropped"]
			| map(. as $kind | $all | map(select(. == $kind)) | length) | join("/")' <<<"$import")
		echo "  report: $counts converted/review/dropped"
		jq -r '.report[] | select(.outcome == "review") | "    review \(.field // "-"): \(.title). \(.detail)"' \
			<<<"$import"
		body=$(jq -c '{yaml, source: "egg"}' <<<"$import")
		if details=$(call 201 POST /admin/templates "$body" 2>"$work/why"); then
			imported=yes
			imports=$((imports + 1))
		fi
	fi

	if [[ $imported == no ]]; then
		why=$(<"$work/why")
		echo "  $why"
		notes+=("not imported: ${why:0:200}")
	else
		template=$(jq -r .template.id <<<"$details")
		templates+=("$template")
		variables=$(variables_of "$details")
		[[ $variables == '{}' ]] || notes+=("server variables set: $variables")

		attempt "$template" "$variables" || true
		[[ $missing_configuration == no ]] || reinstalls+=("$egg")
		if jq -e 'any(.report[]; .field == "install.root")' <<<"$import" >/dev/null; then
			note='without root:'
			[[ $apt_refused == yes ]] && note+=' apt refused,' || note+=' apt not refused,'
			[[ $running == yes ]] && note+=' runs' || note+=' does not run'
			notes+=("$note")
		fi

		if [[ $running != yes ]] &&
			jq -e 'any(.report[]; .field == "install.root")' <<<"$import" >/dev/null; then
			without=$why
			yaml=$(jq -r .yaml <<<"$details" | sed 's/^install:$/install:\n  root: true/')
			body=$(jq -nc --arg yaml "$yaml" '{$yaml, accept_root: true}')
			rooted=$(call 200 PUT "/admin/templates/$template" "$body") ||
				die "the root install of $egg cannot be turned on"
			template=$(jq -r .template.id <<<"$rooted")
			echo '  again, with the root install turned on'
			attempt "$template" "$variables" || true
			[[ $missing_configuration == no ]] || reinstalls+=("$egg (with root)")
			if [[ $running == yes ]]; then
				changes+=("$egg: install.root turned on. Without it: ${without:0:300}")
				notes+=('needs install.root')
			else
				notes+=("does not run with or without root; without: ${without:0:200}")
			fi
		fi

		extra=$(extra_variables "$egg")
		if [[ $running != yes && $extra != '{}' ]]; then
			without=$why
			echo "  again, with $extra"
			attempt "$template" "$(jq -c --argjson extra "$extra" '. + $extra' <<<"$variables")" || true
			[[ $missing_configuration == no ]] || reinstalls+=("$egg (with $extra)")
			if [[ $running == yes ]]; then
				set_by_hand+=("$egg: $extra. With its defaults: ${without:0:300}")
				notes+=("needs $extra")
			else
				notes+=("with its defaults: ${without:0:200}")
			fi
		fi

		if [[ $running == yes ]]; then
			runs=$((runs + 1))
			if filters_output "$egg"; then
				notes+=("own command without '> >(sed …)'" "stop took $stop_took s, world saved: $saved")
				[[ $stopped == 'exit 0' && $saved == yes ]] ||
					unclean+=("$egg: stopped $stopped, world saved: $saved")
			fi
		else
			notes+=("${why:0:200}")
		fi
		call 204 DELETE "/admin/templates/$template" >/dev/null ||
			die "the template of $egg cannot be deleted"
	fi

	joined=$(printf '%s; ' "${notes[@]+"${notes[@]}"}")
	rows+=("$(printf '%-11s %-8s %-13s %-9s %-7s %-8s %s' \
		"$egg" "$imported" "$counts" "$installed" "$running" "$stopped" "${joined%; }")")
	echo "  ${rows[-1]}"
done

stop_daemon

echo
printf '%-11s %-8s %-13s %-9s %-7s %-8s %s\n' egg imported conv/rev/drop installed running stopped notes
printf '%s\n' "${rows[@]}"
echo
echo 'Templates changed by hand:'
if ((${#changes[@]})); then
	printf '  %s\n' "${changes[@]}"
else
	echo '  none'
fi
echo
echo 'Server variables set to make an egg run:'
if ((${#set_by_hand[@]})); then
	printf '  %s\n' "${set_by_hand[@]}"
else
	echo '  none'
fi
echo
echo "Reinstalled after SteamCMD's 'Missing configuration':"
if ((${#reinstalls[@]})); then
	printf '  %s\n' "${reinstalls[@]}"
else
	echo '  none'
fi
echo
echo "$imports of ${#eggs[@]} imported, $runs of ${#eggs[@]} running"
((imports >= need_imports)) || die "fewer than $need_imports imported"
((runs >= need_running)) || die "fewer than $need_running running"
((${#unclean[@]} == 0)) || die "did not stop cleanly: ${unclean[*]}"
echo 'PASSED'
