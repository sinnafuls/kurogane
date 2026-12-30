# Performance

The target: one panel handles 50 nodes and 1,000 servers with the p95 of API reads under 100 ms.

It is met for the reads below, with simulated nodes on one machine. One read outside the test misses it: an audit log search of one or two letters (see "What is still slow").

## Machine

AMD Ryzen 7 7800X3D (16 threads), 30 GB for WSL2, Ubuntu 24.04, kernel 6.18.58.1, Rust 1.99.1, Docker 29.10.2. PostgreSQL 18.7, the image pinned in `deploy/compose.yaml`, with its default settings. The panel, the database, the nodes and the people all ran on this machine.

## Set-up

- A release build of the panel with an empty database.
- 50 nodes that enrol and connect over the real gRPC gateway with mutual TLS.
- 1,000 servers made through the API, 20 on each node, 800 running.
- Put into the database directly: 100,000 audit entries, 10,000 backups, 3,000 schedules with three tasks each, and 60,000 schedule runs. The test database does not require two-factor sign-in.
- Each node sends a heartbeat every 10 seconds with statistics for its running servers, as the daemon does. A running server writes a console line every 10 seconds. Five noisy ones write 1,000 lines a second, the most the daemon lets through.
- 50 people signed in (15 admins, 35 members with five servers each). Each stays on a page for 10 to 20 seconds and asks what that page of the web app asks, as often as it does. Together about 20 requests a second.
- 50 open console sockets.

Latency is counted from when a request was due, not from when it was sent, so a stalled panel shows.

## Results

40 seconds of warm-up, then 10 minutes. Load average 1.09 at the start and 0.16 at the end; something on the machine waited for CPU 0.1 % of the time and for disk 0.2 %.

| Read | Count | Errors | p50 ms | p95 ms | p99 ms | Worst ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| GET /account/activity | 1047 | 0 | 15.9 | 23.4 | 38.1 | 64.5 |
| GET /admin/audit-log | 128 | 0 | 7.0 | 9.9 | 14.0 | 39.1 |
| GET /admin/audit-log?category= | 55 | 0 | 6.9 | 8.2 | 9.4 | 9.4 |
| GET /admin/audit-log?q= | 39 | 0 | 6.6 | 8.1 | 8.5 | 8.5 |
| GET /admin/nodes | 352 | 0 | 11.1 | 16.9 | 21.7 | 33.2 |
| GET /admin/nodes/{id} | 184 | 0 | 4.5 | 9.6 | 35.8 | 196.8 |
| GET /admin/nodes/{id}/allocations | 55 | 0 | 5.5 | 8.5 | 78.4 | 78.4 |
| GET /admin/overview | 75 | 0 | 14.8 | 19.4 | 47.3 | 47.3 |
| GET /auth/session | 2000 | 0 | 3.2 | 5.4 | 26.6 | 193.0 |
| GET /servers (admin, one page of 100) | 1750 | 0 | 5.7 | 8.5 | 15.2 | 50.0 |
| GET /servers (member) | 673 | 0 | 5.4 | 8.0 | 27.6 | 113.6 |
| GET /servers/{id} | 1366 | 0 | 4.4 | 8.2 | 24.1 | 148.6 |
| GET /servers/{id}/activity | 1048 | 0 | 6.6 | 9.5 | 36.4 | 88.8 |
| GET /servers/{id}/backup-settings | 255 | 0 | 6.5 | 8.0 | 10.3 | 27.4 |
| GET /servers/{id}/backups | 255 | 0 | 6.6 | 8.3 | 10.2 | 27.9 |
| GET /servers/{id}/changes | 1718 | 0 | 5.0 | 8.7 | 31.6 | 192.5 |
| GET /servers/{id}/extensions | 512 | 0 | 4.6 | 6.4 | 29.6 | 188.8 |
| GET /servers/{id}/schedules | 374 | 0 | 6.6 | 9.6 | 38.9 | 77.3 |
| GET /servers/{id}/schedules/{id}/runs | 374 | 0 | 3.5 | 4.4 | 5.3 | 22.2 |

No console or node dropped. The nodes sent 3,047,700 console lines. The cause of the few worst cases near 200 ms was not looked into.

### Memory, processor and log

- Resident memory went from 336 MiB to 340 MiB over the 10 minutes. It stopped rising after about five minutes.
- Processor: 6 % of one core on average, 17 % in the busiest second.
- The log had no lines at all while measuring, and no warnings or errors at any point. Set-up wrote 104 lines and the restart 103.

### Restart

The panel stopped in 0.10 s, answered again after 0.12 s, and all 50 nodes were back online after 1.05 s. Each node connected once. The panel sent 1,000 `apply` commands (one for each server), no installs or power actions, and made no new jobs. All 800 servers were still running. Every read due in the next 40 seconds succeeded, with a p95 of at most 23.0 ms. Memory after the restart was 248 MiB.

## What was changed

A search of the audit log read the whole log twice: once for the page and once for the count. `migrations/0015_audit_search.sql` adds a trigram index.

| `GET /admin/audit-log?q=` for a word on 20 of 100,000 lines | Before | After |
| --- | ---: | ---: |
| p50 in the load test | 345.8 ms | 7.1 ms |
| p95 in the load test | 504.6 ms | 22.4 ms |
| Page query (`EXPLAIN ANALYZE`) | 285 ms, sequential scan | 0.5 ms, index |

These two load test runs were 3 minutes each at a similar load (7.6 falling to 3.7 before, 6.8 falling to 2.2 after). The run after still failed, on one other read: `allocations` had a p95 of 152.5 ms from 17 requests, with slow tails on most reads, while other work ran on the machine. Two later runs on a quiet machine, of 3 and 10 minutes, passed every read.

The index costs 7 MB beside a 17 MB table. Inserting 10,000 entries in one statement took 289 ms with it and 124 to 130 ms without. It needs the `pg_trgm` extension, which the owner of the database may add. The migration holds back writes to the log while it builds: about half a second for 100,000 entries.

## What is still slow

- **A search of one or two letters** cannot use a trigram index. With no match in 100,000 entries, the page took 119 ms and the count 108 ms, one after the other. Longer logs take longer, up to the 5 second limit. Putting it right means changing what a search does, such as asking for at least three letters.
- **An admin's whole server list.** The web app asks for every page in turn, ten for 1,000 servers, every 5 seconds. Each request is fast, but the whole walk took 123.8 ms at p50 and 206.9 ms at p95, on a machine with no network delay. Over a real network ten round trips will add up. Putting it right means the list page loading one page at a time.
- **Console lines are held in memory**: up to 1,000 lines of 4 KiB for each server. The test's lines are short. 1,000 servers with full-length lines could hold close to 4 GiB.
- **The nodes come back at the same moment.** The daemon's first retry is always exactly 1 second: its jitter is cut off by the 1 second minimum. With 50 nodes this did no harm.

## How to run it

On Linux with Rust and Docker:

```sh
tools/load.sh
```

It builds the panel, starts its own PostgreSQL container (`kg-load-pg`), takes about five minutes after building and exits non-zero if a read's p95 is 100 ms or more or anything failed. `LOAD_SECONDS` (default 180) and `LOAD_WARMUP` (default 40) change the length, `LOAD_LOG=file` keeps the panel's log and `LOAD_PG` names the container. The program is `crates/kurogane/examples/load`; it is not part of any release and not run in CI.

The server list walk by an admin is printed but not judged, because it is ten reads.

## What it does not show

- The nodes are simulated: no Docker, no game servers, no files, backups or transfers. They report fixed statistics.
- One machine and no real network: no delay, no packet loss, no reverse proxy, no TLS between browser and panel.
- Only reads are timed. Nobody changes anything while measuring.
- A fresh database. Months of use leave larger tables and indexes.
- A clean restart only, not a crash, a lost network or a slow node.
