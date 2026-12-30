# Extension ideas

Ten extensions worth building for Kurogane, ranked by judgement: how much people use the same thing elsewhere,
how much better it could be, and how well it fits what Kurogane already has. Researched 2026-12-30.

Code links are pinned to the commit that was read. Popularity is what each site's own API said that day:

- **panels**: panels a [Blueprint](https://blueprint.zip/browse) extension is installed on (112 listings, themes included)
- **downloads** or **purchases**: from the [Pterodactyl v2 marketplace](https://pterodactyl.io/marketplace) (259 listings)

The two are not comparable with each other. The marketplace counts are small, so read them as a hint.

**Left out because Kurogane has them:** version changer, plugin, mod and modpack installers, players, worlds,
config forms, crash reports, log sharing, trash, subdomains, SFTP import, SQL import and export, bulk actions
and notifications. These are much of what is popular in both stores.

## The ten

| # | Extension | Evidence | Size | Needs from the host |
| --- | --- | --- | --- | --- |
| 1 | [Quick commands and buttons](#1-quick-commands-and-buttons) | 532 downloads | S | UI slot, settings, console write |
| 2 | [Live player query for every game](#2-live-player-query-for-every-game) | 285 panels | M | UDP and TCP to the server's own port |
| 3 | [Resource history and alerts](#3-resource-history-and-alerts) | 173 downloads, 85 panels | M | Stats events, storage, notifications |
| 4 | [Console doctor](#4-console-doctor) | In the core of Pelican and Hydrodactyl | S | Console events, startup write |
| 5 | [Automations](#5-automations) | In Skyport's core, several on the marketplace | L | All events, power, console, backups |
| 6 | [Announcements and maintenance](#6-announcements-and-maintenance) | 692 downloads, 60 panels | S | UI slot, storage |
| 7 | [Rust toolkit](#7-rust-toolkit) | 30 panels, several paid versions | M | Files, schedules, outbound HTTP |
| 8 | [Self-service servers](#8-self-service-servers) | 115 downloads, 72 panels for splitting | L | Server creation, quotas |
| 9 | [MCP server for AI assistants](#9-mcp-server-for-ai-assistants) | 55 and 51 downloads | M | Nothing: uses API keys |
| 10 | [Git deploy](#10-git-deploy) | 16 panels | M | Files, secrets, inbound webhook |

Size is relative: S is mostly interface and settings, L needs new panel or daemon work.

### 1. Quick commands and buttons

Saved console commands as chips under the console, plus admin-defined links such as a map or a shop.

- **Seen in:** [Custom Buttons](https://github.com/pterodactyl/extensions/tree/2a1232df2f0a374e5f9efe492822d3e2b0999e12/custom-buttons), one of Pterodactyl's five official extensions, and [Console Chips](https://blueprint.zip/browse/consolchips).
- **Code:** [`UrlTemplate.php:25`](https://github.com/pterodactyl/extensions/blob/2a1232df2f0a374e5f9efe492822d3e2b0999e12/custom-buttons/src/Services/UrlTemplate.php#L25-L63) fills placeholders, URL-encodes every value and refuses anything that is not http, https or a local path. [`CustomItem.php:89`](https://github.com/pterodactyl/extensions/blob/2a1232df2f0a374e5f9efe492822d3e2b0999e12/custom-buttons/src/Models/CustomItem.php#L89-L92) scopes an item to one server or all.
- **Do better:** Console Chips keeps commands in the browser, so a team cannot share them. Store them per server, and offer defaults by template capability. Add prompts such as `kick {player}`, filled from the player list.
- **Watch for:** a chip must need `console.write`, like typing does. Refuse line breaks in filled-in values, or one chip runs two commands.

### 2. Live player query for every game

Who is online, the map and the slots, for games other than Minecraft Java.

- **Seen in:** [Player Listing](https://blueprint.zip/browse/playerlisting), second only to the version changer among Blueprint extensions that are not themes, and Pelican's `player-counter`.
- **Code:** [`QueryTypeSchemaInterface.php:7`](https://github.com/pelican-dev/plugins/blob/bfe772fd753759e67635f395564c80a1def32c53/player-counter/src/Extensions/Query/QueryTypeSchemaInterface.php#L7-L15) is a small interface that would map well to a Rust trait. Implementations: [`SourceQueryTypeSchema.php:29`](https://github.com/pelican-dev/plugins/blob/bfe772fd753759e67635f395564c80a1def32c53/player-counter/src/Extensions/Query/Schemas/SourceQueryTypeSchema.php#L29-L53) (Source), [`CitizenFXQueryTypeSchema.php:23`](https://github.com/pelican-dev/plugins/blob/bfe772fd753759e67635f395564c80a1def32c53/player-counter/src/Extensions/Query/Schemas/CitizenFXQueryTypeSchema.php#L23-L52) (FiveM, over HTTP) and [`PalworldQueryTypeSchema.php:22`](https://github.com/pelican-dev/plugins/blob/bfe772fd753759e67635f395564c80a1def32c53/player-counter/src/Extensions/Query/Schemas/PalworldQueryTypeSchema.php#L22-L58) (REST API with the admin password). GoldSource, Bedrock and Java are beside them.
- **Fits here:** the daemon already asks a Java server how many play: [`sleep.rs:176`](../crates/akagane/src/sleep.rs#L176). With more protocols, sleep when empty could cover more games.
- **Watch for:** query from the node, because the panel may not reach the game port. Names in the answers are untrusted text. For sleep, no answer must keep meaning "in use".

### 3. Resource history and alerts

CPU, memory, network and disk over days, with alerts such as "memory above 90% for 10 minutes".

- **Seen in:** [Monitoring & Alerts](https://marketplace.pterodactyl.io/v1/products/131380) and [Resource Alerts](https://blueprint.zip/browse/resourcealerts).
- **Code:** Hydrodactyl's [`RecordServerResourceSampleService.php:23`](https://github.com/blueprintframework/hydrodactyl/blob/af3c348ca796e21c1a4e4d93ebde9292df826f23/app/Services/Servers/RecordServerResourceSampleService.php#L23-L59) stores samples, and [`ResourceHistoryController.php:23`](https://github.com/blueprintframework/hydrodactyl/blob/af3c348ca796e21c1a4e4d93ebde9292df826f23/app/Http/Controllers/Api/Client/Servers/ResourceHistoryController.php#L23-L36) serves them so graphs are drawn at once.
- **Do better:** Hydrodactyl [`RecordServerResourceSampleService.php:33`](https://github.com/blueprintframework/hydrodactyl/blob/af3c348ca796e21c1a4e4d93ebde9292df826f23/app/Services/Servers/RecordServerResourceSampleService.php#L33-L37) deletes a server's history when it finds it stopped, which is just when someone wants to see what led to a crash. Keep it, mark starts and crashes on the graph, and thin old samples to 5-minute and hourly averages.
- **Fits here:** readings arrive already: [`hub.rs:467`](../crates/kurogane/src/hub.rs#L467). The disk alert in [`mod.rs:111`](../crates/kurogane/src/notifications/mod.rs#L111) warns at 90% and rearms below 85%, a pattern to copy.

### 4. Console doctor

Watches the console for known failures and offers the fix as a button: wrong Java version, expired Steam token,
full disk, too many threads.

- **Seen in:** Pelican and Hydrodactyl, both in core.
- **Code:** Pelican's [`FeatureSchemaInterface.php:9`](https://github.com/pelican-dev/panel/blob/c34c73aede45d65d73de74f06fd4e94b242e6c42/app/Extensions/Features/FeatureSchemaInterface.php#L9-L19) is the whole contract: phrases to listen for, who may act, and the action. Ready rules: [`JavaVersionSchema.php:21`](https://github.com/pelican-dev/panel/blob/c34c73aede45d65d73de74f06fd4e94b242e6c42/app/Extensions/Features/Schemas/JavaVersionSchema.php#L21-L31) (Java), [`GSLTokenSchema.php:28`](https://github.com/pelican-dev/panel/blob/c34c73aede45d65d73de74f06fd4e94b242e6c42/app/Extensions/Features/Schemas/GSLTokenSchema.php#L28-L34) (Steam token), [`PIDLimitSchema.php:15`](https://github.com/pelican-dev/panel/blob/c34c73aede45d65d73de74f06fd4e94b242e6c42/app/Extensions/Features/Schemas/PIDLimitSchema.php#L15-L25) (threads) and [`SteamDiskSpaceSchema.php:14`](https://github.com/pelican-dev/panel/blob/c34c73aede45d65d73de74f06fd4e94b242e6c42/app/Extensions/Features/Schemas/SteamDiskSpaceSchema.php#L14-L20) (disk). Hydrodactyl also has a crash's log analysed: [`MclogsFeature.tsx:48`](https://github.com/blueprintframework/hydrodactyl/blob/af3c348ca796e21c1a4e4d93ebde9292df826f23/resources/scripts/components/server/features/MclogsFeature.tsx#L48-L60).
- **Do better:** make rules data (phrase, capability, explanation, fix), so the community can add one without writing code.
- **Watch for:** a player can type a trigger phrase in chat. Match only the server's own lines, and never apply a fix without a click. Hide secrets with [`redact.rs:263`](../crates/kurogane/src/game/redact.rs#L263) before anything leaves the panel.

### 5. Automations

"When this happens, if that holds, do these": on a crash, send a webhook, wait 30 seconds, start again.

- **Seen in:** Skyport's workflows, Crafty's reaction tasks, [Automations](https://marketplace.pterodactyl.io/v1/products/131377) (28 downloads) and [Schedules+](https://marketplace.pterodactyl.io/v1/products/134454) (8 purchases).
- **Code:** Skyport's daemon is Rust: [`workflow.rs:486`](https://github.com/skyportsh/skyportd/blob/d8f14890ac834932a7206c3a8c15719eb12c9cec/src/workflow.rs#L486-L526), [`workflow.rs:556`](https://github.com/skyportsh/skyportd/blob/d8f14890ac834932a7206c3a8c15719eb12c9cec/src/workflow.rs#L556) and [`workflow.rs:641`](https://github.com/skyportsh/skyportd/blob/d8f14890ac834932a7206c3a8c15719eb12c9cec/src/workflow.rs#L641). [`workflow.rs:268`](https://github.com/skyportsh/skyportd/blob/d8f14890ac834932a7206c3a8c15719eb12c9cec/src/workflow.rs#L268-L368) is worth studying: it refuses private addresses, pins DNS and follows no redirects. Crafty chains tasks by parent and delay: [`tasks.py:756`](https://gitlab.com/crafty-controller/crafty-4/-/blob/a2005c3e33a771d9ec30e8f97955f83db3850226/app/classes/shared/tasks.py#L756-793).
- **Do better:** several of Skyport's steps do nothing in this version. The CPU, memory, disk, backup and console triggers always answer false ([`workflow.rs:516`](https://github.com/skyportsh/skyportd/blob/d8f14890ac834932a7206c3a8c15719eb12c9cec/src/workflow.rs#L516-L523)), and the backup actions only print a message ([`workflow.rs:675`](https://github.com/skyportsh/skyportd/blob/d8f14890ac834932a7206c3a8c15719eb12c9cec/src/workflow.rs#L675-L688)). Offer only what works.
- **Fits here:** schedules already run command, power and backup steps with delays: [`schedules.rs:19`](../crates/kurogane-core/src/schedules.rs#L19). Add event triggers and conditions to those instead of a second engine. Ship presets, such as a restart with countdown.
- **Watch for:** loops, such as a crash trigger that starts a crashing server. Require a cooldown and a limit on runs per hour. Whoever saves one needs every permission it uses, as schedules do now.

### 6. Announcements and maintenance

Banners with a start and end time, aimed at everyone, one node or one template, that people can dismiss.

- **Seen in:** Pterodactyl's official [Announcements](https://github.com/pterodactyl/extensions/tree/2a1232df2f0a374e5f9efe492822d3e2b0999e12/announcements), second in downloads on the marketplace, and [Announce](https://blueprint.zip/browse/lyrdyannounce).
- **Code:** [`Announcement.php:62`](https://github.com/pterodactyl/extensions/blob/2a1232df2f0a374e5f9efe492822d3e2b0999e12/announcements/src/Models/Announcement.php#L62-L78) has the time window, area targeting and dismissal per person. Pelican's [`Announcement.php:49`](https://github.com/pelican-dev/plugins/blob/bfe772fd753759e67635f395564c80a1def32c53/announcements/src/Models/Announcement.php#L49-L64) is the same idea without dismissal.
- **Do better:** add a maintenance kind tied to a node, shown only to people with servers there, that can also go out through notifications.
- **Watch for:** render a small, safe subset of Markdown, never raw HTML.

### 7. Rust toolkit

For the game Rust: a plugin installer from uMod, and wipes by hand or on a schedule (map only, blueprints too, or
everything).

- **Seen in:** [Rust Server Wiper](https://blueprint.zip/browse/rustserverwiper) (30 panels), [Rust Plugin Installer](https://blueprint.zip/browse/rustplugininstaller) (3), and several paid wipers and managers on the marketplace, such as [Rust Wiper](https://marketplace.pterodactyl.io/v1/products/137778).
- **Code:** [`RustUModService.php:33`](https://github.com/pelican-dev/plugins/blob/bfe772fd753759e67635f395564c80a1def32c53/rust-umod/src/Services/RustUModService.php#L33-L52) shows the uMod search, and [`RustUModPluginsPage.php:107`](https://github.com/pelican-dev/plugins/blob/bfe772fd753759e67635f395564c80a1def32c53/rust-umod/src/Filament/Server/Pages/RustUModPluginsPage.php#L107) the install into `oxide/plugins`.
- **Do better:** that search caches a failed request as "no results" for 30 minutes; cache successes only. It also knows only Oxide and uMod, not Carbon.
- **Fits here:** a new `rust` template capability and another [`mod.rs:238`](../crates/kurogane/src/content/mod.rs#L238). Wipes should take a backup first and list the files they will remove.
- **Not checked:** uMod's terms for automated use, and whether it publishes file hashes. Kurogane's installer needs a hash for each download, so settle that first.

### 8. Self-service servers

An admin gives someone a budget of CPU, memory, disk and server count. They create, resize and split servers
within it.

- **Seen in:** [Server Creator](https://marketplace.pterodactyl.io/v1/products/131381), [Server Splitter](https://blueprint.zip/browse/serversplitter) and Pelican's `user-creatable-servers`.
- **Code:** [`UserResourceLimits.php:74`](https://github.com/pelican-dev/plugins/blob/bfe772fd753759e67635f395564c80a1def32c53/user-creatable-servers/src/Models/UserResourceLimits.php#L74-L114) checks the budget. It also refuses "unlimited" when the budget is limited, an easy case to miss.
- **Do better:** [`UserResourceLimits.php:117`](https://github.com/pelican-dev/plugins/blob/bfe772fd753759e67635f395564c80a1def32c53/user-creatable-servers/src/Models/UserResourceLimits.php#L117-L155) checks and then creates with no lock in that method, so two requests at once may both pass. Reserve the budget in the same transaction.
- **Watch for:** the budget belongs in core, since every way to create or resize a server must respect it. The extension can be the interface on top. It is useful to clubs and friends without any billing.

### 9. MCP server for AI assistants

Lets Claude, Cursor and similar tools read logs, explain a crash or restart a server.

- **Seen in:** [MCP for AI Assistants](https://marketplace.pterodactyl.io/v1/products/131384) and [Panel MCP](https://marketplace.pterodactyl.io/v1/products/132971). Their code was not read, so this rests on the descriptions.
- **Fits here:** it can be a separate program today, before extensions exist. [API keys](api/accounts.md#api-keys) are already limited by permission, server and address, and [`openapi.json`](api/openapi.json) describes the API.
- **Watch for:** console lines and files are written by strangers and may hold instructions aimed at the assistant. Start read-only, keep destructive tools off by default and redact logs.

### 10. Git deploy

Link a folder to a repository and branch, then pull on a click or a push. For bots, FiveM resources and
config kept in Git.

- **Seen in:** [GitClone](https://blueprint.zip/browse/gitclone), which clones public or private repositories, also while the server is off. Its code was not read.
- **Do better:** GitClone is described as a clone, not an ongoing link. Show what a pull would change, back up first, and restart or run a command afterwards.
- **Watch for:** use read-only deploy keys, encrypted and never written to the server's files. Verify webhook signatures, refuse private addresses, and turn off Git hooks and submodules.

## Better in core than as an extension

These need privileges that a sandboxed extension should not have.

| Idea | Why | Reference |
| --- | --- | --- |
| Private networks between one owner's servers, such as Velocity and its backends | Kurogane turns off traffic between containers on purpose ([`docker.rs:260`](../crates/akagane/src/docker.rs#L260)); an exception belongs in the daemon | [`server_lifecycle.rs:2622`](https://github.com/skyportsh/skyportd/blob/d8f14890ac834932a7206c3a8c15719eb12c9cec/src/server_lifecycle.rs#L2622-L2690) |
| Firewall rules per server | Changes the host's iptables | [`firewall.rs:186`](https://github.com/skyportsh/skyportd/blob/d8f14890ac834932a7206c3a8c15719eb12c9cec/src/firewall.rs#L186-L246) (validation), [`firewall.rs:511`](https://github.com/skyportsh/skyportd/blob/d8f14890ac834932a7206c3a8c15719eb12c9cec/src/firewall.rs#L511) (sync) |
| Deduplicated backups | Changes the backup format. Several paid ones exist, such as [Deduplicated Backups](https://marketplace.pterodactyl.io/v1/products/134700) | Crafty stores each file once by BLAKE2 hash, with a manifest per backup: [`backup_mgr.py:443`](https://gitlab.com/crafty-controller/crafty-4/-/blob/a2005c3e33a771d9ec30e8f97955f83db3850226/app/classes/shared/backup_mgr.py#L443-524) |
| Single sign-on and passkeys | Sign-in should not depend on an extension. [SSO](https://marketplace.pterodactyl.io/v1/products/sso) has 375 downloads. The spec has both after v1 | Pelican's [`OAuth/Schemas`](https://github.com/pelican-dev/panel/tree/c34c73aede45d65d73de74f06fd4e94b242e6c42/app/Extensions/OAuth/Schemas) |

## Runners-up

- **Public status page:** uptime, incidents and maintenance ([PawStatus](https://marketplace.pterodactyl.io/v1/products/131910)). Builds on 2, 3 and 6.
- **Server expiry:** suspend at a date, with renewal ([Server Expiry](https://marketplace.pterodactyl.io/v1/products/130837), 76 downloads).
- **Translations:** 112 panels ([Translations](https://blueprint.zip/browse/translations)). Best as text files in core.
- **SRV records for more games:** Hydrodactyl makes one for Rust: [`RustSubdomainFeature.php:38`](https://github.com/blueprintframework/hydrodactyl/blob/af3c348ca796e21c1a4e4d93ebde9292df826f23/app/Services/Subdomain/Features/RustSubdomainFeature.php#L38-L53). Check that the game's client reads it before copying.
- **Steam Workshop mods:** for example [Project Zomboid](https://marketplace.pterodactyl.io/v1/products/134627), with load order.
- **Votifier tester:** send a test vote ([31 panels](https://blueprint.zip/browse/votifiertester)). Small and self-contained, so a good example for new authors.

## What the extension API needs

Building these would call for:

1. **Events:** server state, crash, backup finished, stats and console lines. Pterodactyl's [`OperationCompleted.php:16`](https://github.com/pterodactyl/panel/blob/b75bb8801781ba9264b097ddc36a43dcde378e90/app/Events/Server/OperationCompleted.php#L16-L25) covers installs, backups and transfers but not crashes, stats or console, which 3, 4 and 5 need.
2. **UI slots:** under the console, on a server's row, a banner area, a server tab and an admin page. Pterodactyl's [slot list](https://docs.pterodactyl.io/v2/extensions/reference) is a good checklist, and its [`hello-world`](https://github.com/pterodactyl/panel/tree/b75bb8801781ba9264b097ddc36a43dcde378e90/packages/hello-world) a good starter to imitate.
3. **Grants that name their target:** "HTTP to umod.org" or "this server's query port", not "network".
4. **Storage, settings and secrets** for each extension, deleted with it.
5. **Failures kept in:** Pterodactyl catches an extension's error in an event and records it: [`ExtensionProvider.php:256`](https://github.com/pterodactyl/panel/blob/b75bb8801781ba9264b097ddc36a43dcde378e90/app/Extensions/ExtensionProvider.php#L256-L272).

**Build first:** quick commands (1). It is small and exercises slots, settings, storage and permissions. Then
live query (2), which tests network grants, and console doctor (4), which tests console events.

## Licences

Kurogane is AGPL-3.0. This is a reading of the licence files, not legal advice.

| Source | Licence | Reuse |
| --- | --- | --- |
| [pterodactyl/panel](https://github.com/pterodactyl/panel), [skyportsh/panel](https://github.com/skyportsh/panel) | MIT | Yes, keep the notice |
| [hydrodactyl](https://github.com/blueprintframework/hydrodactyl) | Apache-2.0, with MIT parts from Pterodactyl | Yes, keep the notices |
| [pelican-dev/panel](https://github.com/pelican-dev/panel) (`pelican/panel` holds the same commit) | AGPL-3.0 | Yes |
| [pelican-dev/plugins](https://github.com/pelican-dev/plugins), [crafty-4](https://gitlab.com/crafty-controller/crafty-4) | GPL-3.0 | Yes, those parts stay GPL |
| [skyportd](https://github.com/skyportsh/skyportd), [pterodactyl/extensions](https://github.com/pterodactyl/extensions) | No licence file found | Ideas only, until the authors say |
| Blueprint and marketplace listings | Varies, many are paid | Ideas only; their code was not read |
