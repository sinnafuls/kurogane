// Templates, eggs and members that the milestone 4 tests set up.
import { readFileSync } from 'node:fs';
import type { Page } from '@playwright/test';
import { psql } from './backend';
import { test as panelTest, type Fleet, type TestServer } from './panel';

/**
 * The test of the specs that add templates. It removes them, and their servers, afterwards: the
 * new-server form preselects the newest template, and other tests in the same panel expect that
 * to be Paper.
 */
export const test = panelTest.extend<{ builtInsOnly: void }>({
	builtInsOnly: [
		async ({ panel }, use) => {
			await use();
			psql(
				panel.databaseUrl,
				`DELETE FROM servers WHERE template_id IN (SELECT id FROM templates WHERE source <> 'native');
				DELETE FROM templates WHERE source <> 'native'`
			);
		},
		{ auto: true }
	]
});

export interface Variable {
	key: string;
	label: string;
	default: string;
	rules: string;
	editable?: boolean;
	hidden?: boolean;
}

export const serverName: Variable = {
	key: 'SERVER_NAME',
	label: 'Server name',
	default: 'My server',
	rules: '{ type: string, min: 1, max: 20 }',
	editable: true
};

/** One variable of each kind, and one that members may not change or not see. */
export const variables: Variable[] = [
	serverName,
	{
		key: 'MAX_PLAYERS',
		label: 'Player slots',
		default: '10',
		rules: '{ type: integer, min: 1, max: 64 }',
		editable: true
	},
	{ key: 'PVP', label: 'Fighting', default: 'true', rules: '{ type: boolean }', editable: true },
	{
		key: 'DIFFICULTY',
		label: 'Difficulty',
		default: 'normal',
		rules: '{ type: choice, options: [easy, normal, hard] }',
		editable: true
	},
	{ key: 'LICENCE', label: 'Licence', default: 'abc', rules: '{ type: string, max: 64 }' },
	{
		key: 'ADMIN_PASSWORD',
		label: 'Admin password',
		default: 'sesame',
		rules: '{ type: string, max: 64 }',
		hidden: true
	}
];

export const command = './server --name "{{SERVER_NAME}}" --port {{SERVER_PORT}}';

export interface TemplateText {
	description?: string;
	startup?: string;
	root?: boolean;
	variables?: Variable[];
}

/** A whole template as an admin would write it. */
export function templateYaml(name: string, text: TemplateText = {}): string {
	const listed = (text.variables ?? [serverName])
		.map(
			(variable) => `  - key: ${variable.key}
    label: ${JSON.stringify(variable.label)}
    default: ${JSON.stringify(variable.default)}
    editable: ${variable.editable ?? false}
    hidden: ${variable.hidden ?? false}
    rules: ${variable.rules}
`
		)
		.join('');
	return `schema: kurogane/v1
name: ${JSON.stringify(name)}
description: ${JSON.stringify(text.description ?? 'A game for tests')}
symbol: Tg
capabilities: [tiny-game]
images:
  Stable: example.test/game:1
  Beta: example.test/game:2
startup: ${JSON.stringify(text.startup ?? command)}
ready:
  contains: "Done ("
stop:
  signal: SIGINT
  timeout: 30s
install:
  image: example.test/installer:1
  entrypoint: bash
${text.root ? '  root: true\n' : ''}  script: |
    #!/bin/bash
    echo "the install script of this test"
  timeout: 10m
variables:
${listed}`;
}

export async function addTemplate(fleet: Fleet, yaml: string, source = 'custom') {
	const { template } = await fleet.post(
		'/admin/templates',
		{ yaml, source, accept_root: /^ {2}root: true$/m.test(yaml) },
		201
	);
	return template as { id: string; name: string; version: number };
}

/** Saves the next version, as another admin would. */
export async function saveTemplate(page: Page, fleet: Fleet, id: string, yaml: string) {
	const reply = await page.request.put(`${fleet.panel.url}/api/v1/admin/templates/${id}`, {
		headers: { origin: fleet.panel.url },
		data: { yaml, accept_root: false }
	});
	if (reply.status() !== 200) throw new Error(`PUT: ${reply.status()} ${await reply.text()}`);
	return (await reply.json()).template as { id: string; version: number };
}

/** The latest version of the template with this name, or nothing. */
export async function templateNamed(fleet: Fleet, name: string) {
	const { items } = await fleet.get('/admin/templates?limit=100');
	return items.find((item: any) => item.name === name);
}

/** Signs in as a new account that has these permissions on the server. */
export async function signInAsMember(
	fleet: Fleet,
	server: TestServer,
	permissions: string[]
): Promise<string> {
	const member = fleet.user();
	psql(
		fleet.panel.databaseUrl,
		`INSERT INTO server_members (server_id, user_id, permissions)
		SELECT '${server.id}', id, '{${permissions.join(',')}}' FROM users
		WHERE username = '${member}'`
	);
	await fleet.signIn(member);
	return member;
}

/** The text of one of the importer's fixture eggs. */
export const fixtureEgg = (name: string) =>
	readFileSync(
		new URL(`../../../crates/kurogane-template/tests/eggs/${name}.json`, import.meta.url),
		'utf8'
	);
