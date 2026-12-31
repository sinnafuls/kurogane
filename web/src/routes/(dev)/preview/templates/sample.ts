// Sample templates and a sample egg import. Loaded only under `vite dev`.
import {
	failure,
	type EggImport,
	type Failure,
	type Result,
	type Template,
	type TemplateDetails,
	type TemplateGroup,
	type TemplateVariable
} from '#lib/api/panel.js';
import type { TemplatesApi } from '#lib/features/templates/api.js';

export { viewer } from '../servers/sample.js';

const text = (min: number, max: number) => ({ type: 'string' as const, min, max, pattern: null });

function variable(
	key: string,
	label: string,
	description: string,
	value: string,
	rules: TemplateVariable['rules'],
	more: Partial<TemplateVariable> = {}
): TemplateVariable {
	return {
		key,
		label,
		description,
		default: value,
		editable: true,
		hidden: false,
		optional: false,
		rules,
		...more
	};
}

const valheimVariables: TemplateVariable[] = [
	variable('SERVER_NAME', 'Server name', 'Shown in the server browser.', 'My Valheim server', {
		...text(1, 64)
	}),
	variable('WORLD', 'World name', 'The save that is loaded.', 'Dedicated', text(1, 32)),
	variable('PASSWORD', 'Server password', 'At least 5 characters.', 'secret', text(5, 20)),
	variable('PUBLIC_SERVER', 'Public server', 'Lists the server in the browser.', '1', {
		type: 'boolean',
		digits: true,
		must_be_true: false
	}),
	variable('BACKUP_COUNT', 'Backups kept', 'Older ones are deleted.', '4', {
		type: 'integer',
		min: 0,
		max: 100
	}),
	variable(
		'SRCDS_APPID',
		'App ID',
		'The Steam app that is installed.',
		'896660',
		{ type: 'integer', min: 1, max: 9_999_999 },
		{ editable: false }
	)
];

function template(
	id: string,
	name: string,
	symbol: string,
	source: Template['source'],
	version: number,
	servers: number,
	capabilities: string[],
	more: Partial<Template> = {}
): Template {
	return {
		id,
		slug: id.replace(/-v\d+$/, ''),
		name,
		symbol,
		source,
		version,
		servers,
		outdated_servers: 0,
		capabilities,
		description: '',
		images: [{ label: 'Default', image: 'ghcr.io/parkervcp/games:source' }],
		install_root: false,
		variables: [],
		group_id: capabilities.includes('minecraft-java') ? 'minecraft' : null,
		...more
	};
}

export const valheim = template('valheim-v3', 'Valheim', 'Vh', 'egg', 3, 4, ['steamcmd'], {
	description: 'A brutal exploration and survival game for 1 to 10 players.',
	outdated_servers: 3,
	images: [{ label: 'Default', image: 'ghcr.io/parkervcp/games:valheim' }],
	variables: valheimVariables
});

/** A version that servers are still on. */
export const valheimOld: Template = { ...valheim, id: 'valheim-v2', version: 2 };

/** A template whose every text tries something: a right-to-left override, markup, great length. */
export const hostile = template(
	'hostile-v1',
	'Mine\u202egnp.exe\u202c <img src=x onerror=alert(1)> craft server with a name that goes on and on',
	'\u202eX',
	'egg',
	1,
	0,
	['<b>bold</b>', 'a-capability-with-a-very-long-name-that-has-no-spaces-in-it-at-all']
);

export const templates: Template[] = [
	template('minecraft-paper-v4', 'Minecraft (Paper)', 'Mc', 'native', 4, 6, [
		'minecraft-java',
		'plugins'
	]),
	template('minecraft-fabric-v4', 'Minecraft (Fabric)', 'Mf', 'native', 4, 1, [
		'minecraft-java',
		'mods'
	]),
	template('palworld-v2', 'Palworld', 'Pw', 'egg', 2, 1, ['steamcmd']),
	valheim,
	template('terraria-v1', 'Terraria (tShock)', 'Te', 'egg', 1, 0, []),
	template('factorio-v5', 'Factorio', 'Fa', 'custom', 5, 2, ['rcon'], { install_root: true })
];

export const valheimYaml = `schema: kurogane/v1
name: Valheim
symbol: Vh
description: A brutal exploration and survival game for 1 to 10 players.
capabilities: [steamcmd]
images:
  Default: ghcr.io/parkervcp/games:valheim
startup: ./valheim_server.x86_64 -nographics -batchmode -name "{{SERVER_NAME}}" -port {{SERVER_PORT}} -world "{{WORLD}}" -password "{{PASSWORD}}" -public {{PUBLIC_SERVER}}
ready:
  contains: "DungeonDB Start"
stop:
  signal: SIGINT
  timeout: 60s
install:
  image: ghcr.io/parkervcp/installers:debian
  entrypoint: bash
  script: |
    #!/bin/bash
    # steamcmd Base Installation Script
    apt -y update
    apt -y --no-install-recommends install curl lib32gcc-s1 ca-certificates

    mkdir -p /mnt/server/steamcmd
    curl -sSL -o steamcmd.tar.gz https://steamcdn-a.akamaihd.net/client/installer/steamcmd_linux.tar.gz
    tar -xzvf steamcmd.tar.gz -C /mnt/server/steamcmd
    cd /mnt/server/steamcmd

    ./steamcmd.sh +force_install_dir /mnt/server +login anonymous +app_update {{SRCDS_APPID}} validate +quit
    echo "Install complete"
  timeout: 30m
variables:
  - key: SERVER_NAME
    label: Server name
    description: Shown in the server browser.
    default: My Valheim server
    editable: true
    rules: { type: string, min: 1, max: 64 }
  - key: WORLD
    label: World name
    description: The save that is loaded.
    default: Dedicated
    editable: true
    rules: { type: string, min: 1, max: 32 }
  - key: PASSWORD
    label: Server password
    description: At least 5 characters.
    default: secret
    editable: true
    rules: { type: string, min: 5, max: 20 }
  - key: PUBLIC_SERVER
    label: Public server
    description: Lists the server in the browser.
    default: "1"
    editable: true
    rules: { type: boolean, digits: true }
  - key: BACKUP_COUNT
    label: Backups kept
    description: Older ones are deleted.
    default: "4"
    editable: true
    rules: { type: integer, min: 0, max: 100 }
  - key: SRCDS_APPID
    label: App ID
    description: The Steam app that is installed.
    default: "896660"
    editable: false
    rules: { type: integer, min: 1, max: 9999999 }
config_files: []
`;

/** What the panel reports for the Valheim egg, shortened. */
export const valheimImport: EggImport = {
	format: 'PTDL_v2',
	name: 'Valheim',
	symbol: 'Vh',
	yaml: valheimYaml,
	report: [
		{ outcome: 'converted', field: 'name', title: 'Name', detail: 'Valheim' },
		{
			outcome: 'converted',
			field: 'images',
			title: 'Images',
			detail: '1 listed; the default is ghcr.io/parkervcp/games:valheim.'
		},
		{
			outcome: 'converted',
			field: 'variables',
			title: '6 variables',
			detail: 'Names, defaults and who can edit them.'
		},
		{
			outcome: 'converted',
			field: 'startup',
			title: 'Startup command',
			detail: 'Copied, with placeholders for values.'
		},
		{ outcome: 'converted', field: 'stop', title: 'Stop signal', detail: '^C is SIGINT.' },
		{
			outcome: 'review',
			field: 'variables.PASSWORD.rules',
			title: 'Password rule not fully understood',
			detail: 'The rule regex:/^[\\w.]*$/ has no direct match. Length limits were kept.'
		},
		{
			outcome: 'review',
			field: 'install.root',
			title: 'May need root',
			detail:
				'The script uses apt. Installing system packages needs root, which an import never turns on.'
		},
		{
			outcome: 'review',
			field: 'install',
			title: 'Read the install script',
			detail: 'It downloads files. Check where they come from before using the template.'
		},
		{
			outcome: 'review',
			field: 'capabilities',
			title: 'Capabilities',
			detail: 'Suggested from the egg: steamcmd. Confirm them.'
		},
		{
			outcome: 'dropped',
			field: null,
			title: 'Features',
			detail: 'Panel features have no equivalent: ["steam_disk_space"]'
		},
		{
			outcome: 'dropped',
			field: null,
			title: 'Author',
			detail: 'Templates have no author. The egg names magi1053@outlook.com.'
		}
	]
};

/** A file name that reads as another one. */
export const hostileFileName = 'egg-\u202enosj.exe';

/** An egg whose own text is hostile, to show that none of it is trusted. */
export const hostileImport: EggImport = {
	...valheimImport,
	name: hostile.name,
	symbol: hostile.symbol,
	format: 'PTDL_v2\u202e',
	report: [
		{
			outcome: 'review',
			field: 'variables.PASSWORD.rules',
			title: 'Rule of <script>alert(1)</script> \u202edrowssaP\u202c',
			detail:
				'A-detail-without-any-spaces-that-is-far-longer-than-the-column-it-has-to-fit-in-so-it-must-wrap-somewhere.\nA second line.'
		},
		...valheimImport.report.slice(0, 2)
	]
};

const WAIT_MS = 400;
const wait = () => new Promise((done) => setTimeout(done, WAIT_MS));
const never = <T>() => new Promise<T>(() => {});

function refused(status: number, code: Failure['code'], field?: string, message?: string): Failure {
	const answer = failure(status, code, field ? undefined : message);
	if (field && message) answer.fields[field] = message;
	return answer;
}

const yamlMistake =
	'this is not a template: invalid type: string "sixty", expected a duration such as 60s at line 12, column 12';

/** A panel made of the samples. `state` names what goes wrong. */
export function sampleTemplates(state: string | null): TemplatesApi {
	const all = [...templates, hostile];
	const known = new Map<string, Template>([...all, valheimOld].map((item) => [item.id, item]));
	const ok = <T>(data: T): Result<T> => ({ ok: true, data });
	/** The groups of the samples, in their order. A change is kept until the page is left. */
	let groups: TemplateGroup[] = [
		{ id: 'minecraft', name: 'Minecraft', templates: 0 },
		{ id: 'apps', name: 'Applications', templates: 0 }
	];
	/** Where a template was moved to. */
	const moved = new Map<string, string | null>();
	const placed = (item: Template): Template => {
		const to = moved.get(item.id);
		const id = to === undefined ? item.group_id : to;
		return { ...item, group_id: groups.some((group) => group.id === id) ? id : null };
	};
	/** Somebody else saved a version, which is found out when a save is refused. */
	let overtaken = false;

	return {
		async list() {
			if (state === 'loading') return never();
			await wait();
			if (state === 'error') return failure(0, 'unreachable');
			const items = state === 'empty' ? [] : state === 'hostile' ? all : templates;
			if (overtaken) {
				return ok({
					items: items.map((item) =>
						item.id === valheim.id ? { ...valheim, id: 'valheim-v4', version: 4 } : placed(item)
					),
					more: false
				});
			}
			return ok({ items: items.map(placed), more: false });
		},
		async get(id) {
			if (state === 'loading') return never();
			await wait();
			if (state === 'error') return failure(0, 'unreachable');
			const found = known.get(id);
			if (!found || state === 'missing') return failure(404, 'not_found');
			const yaml = valheimYaml
				.replace('name: Valheim', `name: ${JSON.stringify(found.name)}`)
				.replace('symbol: Vh', `symbol: ${JSON.stringify(found.symbol)}`);
			return ok<TemplateDetails>({
				template: found,
				yaml: found.install_root
					? yaml.replace('  image: ghcr', '  root: true\n  image: ghcr')
					: yaml
			});
		},
		async create(body) {
			await wait();
			if (state === 'yaml-error') return refused(422, 'validation_failed', 'yaml', yamlMistake);
			if (state === 'check-error') {
				return refused(422, 'validation_failed', 'yaml', '{{WORLD_NAME}} is not a variable');
			}
			if (/^\s*root:\s*true/m.test(body.yaml) && !body.accept_root) {
				return refused(422, 'validation_failed', 'accept_root', 'Accept the warning first.');
			}
			return ok<TemplateDetails>({
				template: { ...valheim, id: 'new-v1', version: 1, servers: 0, outdated_servers: 0 },
				yaml: body.yaml
			});
		},
		async update(id, body) {
			await wait();
			if (state === 'conflict' && id !== 'valheim-v4') {
				overtaken = true;
				return failure(409, 'conflict');
			}
			if (state === 'yaml-error') return refused(422, 'validation_failed', 'yaml', yamlMistake);
			const found = known.get(id) ?? valheim;
			return ok<TemplateDetails>({
				template: {
					...found,
					id: `${found.slug}-v${found.version + 1}`,
					version: found.version + 1
				},
				yaml: body.yaml
			});
		},
		async remove() {
			await wait();
			if (state === 'in-use') {
				return failure(409, 'template_in_use', 'A server was made with it a moment ago.');
			}
			return { ok: true, data: undefined };
		},
		async groups() {
			await wait();
			if (state === 'error') return failure(0, 'unreachable');
			const items = [...known.values()].filter((item) => item.id !== valheimOld.id).map(placed);
			return ok(
				groups.map((group) => ({
					...group,
					templates: items.filter((item) => item.group_id === group.id).length
				}))
			);
		},
		async createGroup(name) {
			await wait();
			const group = { id: `group-${name}`, name, templates: 0 };
			groups = [...groups, group];
			return ok(group);
		},
		async renameGroup(id, name) {
			await wait();
			groups = groups.map((group) => (group.id === id ? { ...group, name } : group));
			return ok({ id, name, templates: 0 });
		},
		async orderGroups(ids) {
			await wait();
			groups = ids.flatMap((id) => groups.filter((group) => group.id === id));
			return { ok: true, data: undefined };
		},
		async removeGroup(id) {
			await wait();
			groups = groups.filter((group) => group.id !== id);
			return { ok: true, data: undefined };
		},
		async move(id, groupId) {
			await wait();
			moved.set(id, groupId);
			return { ok: true, data: undefined };
		},
		async importEgg() {
			await wait();
			if (state === 'refused') {
				return refused(
					422,
					'validation_failed',
					'egg',
					'This egg asks for a privileged install, which is not supported.'
				);
			}
			if (state === 'not-an-egg') {
				return refused(
					422,
					'validation_failed',
					'egg',
					'This is not an egg: expected value at line 1 column 1'
				);
			}
			return ok(state === 'hostile' ? hostileImport : valheimImport);
		}
	};
}
