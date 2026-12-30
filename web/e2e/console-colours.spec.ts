// How the console colours a line. Rows are plain text with escape sequences, so no page is needed.
import { expect, test } from '@playwright/test';
import { entryRows, entryText, lineLevel } from '../src/lib/features/console/format';

const line = (text: string) =>
	({ kind: 'line', seq: 1, at: 0, level: lineLevel(text), text }) as const;

/** The row after the time and the level column, with `{31}` for a colour and `{0}` for none. */
function row(text: string): string {
	const rows = entryRows(line(text), { cols: 400, compact: false });
	expect(rows).toHaveLength(1);
	const column = lineLevel(text)
		? /^\x1b\[90m[\d:]+\x1b\[0m {2}\x1b\[\d+m.{5}\x1b\[0m {2}/
		: /^.{26}/;
	return rows[0]
		.replace(column, '')
		.replaceAll('\x1b[0m\x1b[', '\x1b[')
		.replace(/\x1b\[(\d+)m/g, '{$1}');
}

for (const [what, text, shown] of [
	['a plugin', '[13:44:28 INFO]: [spark] Hello', '{90}[13:44:28 INFO]: {36}[spark]{0} Hello'],
	['a warning', '[13:44:28 WARN]: [spark] Slow', '{90}[13:44:28 WARN]: {33}[spark] Slow{0}'],
	[
		'an error',
		'[12:00:00] [Server thread/ERROR]: Broken',
		'{90}[12:00:00] [Server thread/ERROR]: {31}Broken{0}'
	],
	[
		'a stack trace',
		'    at net.minecraft.Server.run(Server.java:1)',
		'{31}    at net.minecraft.Server.run(Server.java:1){0}'
	],
	[
		'a server that is ready',
		'[13:44:29 INFO]: Done (4.608s)! For help, type "help"',
		'{90}[13:44:29 INFO]: {32}Done (4.608s)! For help, type "help"{0}'
	],
	[
		'a player who joins',
		'[13:44:56 INFO]: System chat: brawn joined the game',
		'{90}[13:44:56 INFO]: {32}System chat: brawn joined the game{0}'
	],
	[
		'chat about joining and errors',
		'[13:44:56 INFO]: <anna> ERROR bob joined the game',
		'{90}[13:44:56 INFO]: {0}<anna> ERROR bob joined the game'
	],
	[
		'a link',
		'[13:44:28 INFO]: see https://docs.papermc.io/paper now',
		'{90}[13:44:28 INFO]: {0}see {94}https://docs.papermc.io/paper{0} now'
	],
	[
		'a line with colours of its own',
		'[13:44:28 INFO]: \x1b[35mpurple\x1b[0m https://example.org',
		'[13:44:28 INFO]: {35}purple{0} https://example.org'
	],
	[
		'a line without a level',
		'Starting org.bukkit.craftbukkit.Main',
		'Starting org.bukkit.craftbukkit.Main'
	]
] as const) {
	test(`the console colours ${what}`, () => {
		expect(row(text)).toBe(shown);
		// The log that is downloaded has no colours.
		expect(entryText(line(text))).not.toContain('\x1b');
	});
}

test('a very long hostile line is coloured quickly', () => {
	const text = `[13:44:28 INFO]: ${'[['.repeat(8000)}${'http://'.repeat(4000)}`;
	const began = performance.now();
	entryRows(line(text), { cols: 200, compact: false });
	expect(performance.now() - began).toBeLessThan(1000);
});
