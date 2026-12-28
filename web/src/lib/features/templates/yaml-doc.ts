// Finds places in a template's YAML, so that the report, the root switch and the panel's
// messages can point at them. It reads the text with the editor's own grammar and never
// rewrites more than the one line it is asked to change. Loaded together with the editor.
import { yamlLanguage } from '@codemirror/lang-yaml';

type Node = ReturnType<typeof yamlLanguage.parser.parse>['topNode'];

export interface Place {
	/** The key with its value. */
	from: number;
	to: number;
	/** The value alone. */
	valueFrom: number;
	valueTo: number;
}

export interface Change {
	from: number;
	to: number;
	insert: string;
}

function children(node: Node, name?: string): Node[] {
	const found: Node[] = [];
	for (let child = node.firstChild; child; child = child.nextSibling) {
		if (!name || child.name === name) found.push(child);
	}
	return found;
}

/** The node itself, without a tag or an anchor in front of it. */
function bare(node: Node | null): Node | null {
	let current = node;
	while (current && (current.name === 'Tagged' || current.name === 'Anchored')) {
		current = current.lastChild;
	}
	return current;
}

function valueOf(pair: Node): Node | null {
	let afterColon = false;
	for (let child = pair.firstChild; child; child = child.nextSibling) {
		if (afterColon) return bare(child);
		if (child.name === ':') afterColon = true;
	}
	return null;
}

const escapes: Record<string, string> = {
	'0': '\0',
	a: '\u0007',
	b: '\b',
	t: '\t',
	n: '\n',
	v: '\v',
	f: '\f',
	r: '\r',
	e: '\u001b',
	' ': ' ',
	'"': '"',
	'/': '/',
	'\\': '\\',
	N: '\u0085',
	_: '\u00a0',
	L: '\u2028',
	P: '\u2029'
};

function unquote(raw: string): string {
	if (raw.startsWith("'")) return raw.slice(1, -1).replace(/''/g, "'");
	return raw
		.slice(1, -1)
		.replace(/\\\r?\n[ \t]*/g, '')
		.replace(/\\(x[0-9a-fA-F]{2}|u[0-9a-fA-F]{4}|U[0-9a-fA-F]{8}|.)/g, (whole, code: string) => {
			if (code.length > 1) {
				const point = Number.parseInt(code.slice(1), 16);
				return point <= 0x10ffff ? String.fromCodePoint(point) : whole;
			}
			return escapes[code] ?? whole;
		});
}

/** The text of a `|` or `>` block as the file would hold it. A folded block is not folded. */
function block(node: Node, text: string): string {
	const header = text.slice(node.from, node.to).split('\n', 1)[0];
	const content = children(node, 'BlockLiteralContent')[0];
	if (!content) return '';
	const start = text.lastIndexOf('\n', content.from - 1) + 1;
	const lines = text.slice(start, content.to).split('\n');
	const depth = Math.min(
		...lines
			.filter((line) => line.trim() !== '')
			.map((line) => line.length - line.trimStart().length)
	);
	const body = lines.map((line) => line.slice(Number.isFinite(depth) ? depth : 0)).join('\n');
	if (header.includes('+')) return `${body}\n`;
	const clipped = body.replace(/\n+$/, '');
	return header.includes('-') ? clipped : `${clipped}\n`;
}

/** What a value says, or nothing when it is a list or a mapping. */
function scalar(node: Node | null, text: string): string | undefined {
	if (!node) return undefined;
	const raw = text.slice(node.from, node.to);
	if (node.name === 'QuotedLiteral') return unquote(raw);
	if (node.name === 'BlockLiteral') return block(node, text);
	if (/Literal$/.test(node.name)) return raw.trim();
	return undefined;
}

function keyOf(pair: Node, text: string): string | undefined {
	const key = children(pair, 'Key')[0];
	return scalar(bare(key?.firstChild ?? null), text);
}

function isMapping(node: Node | null): node is Node {
	return node?.name === 'BlockMapping' || node?.name === 'FlowMapping';
}

function isSequence(node: Node | null): node is Node {
	return node?.name === 'BlockSequence' || node?.name === 'FlowSequence';
}

function root(text: string): Node | null {
	const tree = yamlLanguage.parser.parse(text);
	const document = children(tree.topNode, 'Document')[0];
	return bare(document?.firstChild ?? null);
}

function pairIn(mapping: Node, key: string, text: string): Node | undefined {
	return children(mapping, 'Pair').find((pair) => keyOf(pair, text) === key);
}

/** The names a list item goes by: variables have a key, files a path. */
const itemNames = ['key', 'path', 'label', 'name'];

function itemIn(sequence: Node, name: string, text: string): Node | undefined {
	const items = children(sequence, 'Item');
	const named = items.find((item) => {
		const value = bare(item.firstChild);
		if (!isMapping(value)) return false;
		return itemNames.some((key) => {
			const pair = pairIn(value, key, text);
			return pair !== undefined && scalar(valueOf(pair), text) === name;
		});
	});
	if (named) return named;
	return /^\d+$/.test(name) ? items[Number(name)] : undefined;
}

function placeOf(node: Node, value: Node | null): Place {
	return {
		from: node.from,
		to: node.to,
		valueFrom: value?.from ?? node.from,
		valueTo: value?.to ?? node.to
	};
}

/**
 * Where a part of the template is, named as the import report names it: `install.script`,
 * `variables.PASSWORD.rules`. A name that leads only part of the way gives the last part
 * that exists. Names with dots in them, such as a file's path, are tried whole first.
 */
export function locate(text: string, field: string): Place | undefined {
	const start = root(text);
	const parts = field.split('.').filter(Boolean);
	if (!start || parts.length === 0) return undefined;

	function walk(node: Node | null, rest: string[]): Place | undefined {
		if (!node || rest.length === 0) return undefined;
		for (let taken = rest.length; taken >= 1; taken--) {
			const name = rest.slice(0, taken).join('.');
			let found: Node | undefined;
			let value: Node | null = null;
			if (isMapping(node)) {
				found = pairIn(node, name, text);
				value = found ? valueOf(found) : null;
			} else if (isSequence(node)) {
				found = itemIn(node, name, text);
				value = found ? bare(found.firstChild) : null;
			}
			if (found) return walk(value, rest.slice(taken)) ?? placeOf(found, value);
		}
		return undefined;
	}

	return walk(start, parts);
}

/** The text with another `name`, or as it is where it has no name to replace. */
export function withName(text: string, name: string): string {
	const place = locate(text, 'name');
	if (!place || place.valueFrom === place.from) return text;
	// A JSON string is also a YAML one.
	return text.slice(0, place.valueFrom) + JSON.stringify(name) + text.slice(place.valueTo);
}

function installPair(text: string, key: string): { install: Node; pair?: Node } | undefined {
	const start = root(text);
	if (!isMapping(start)) return undefined;
	const install = pairIn(start, 'install', text);
	const mapping = install ? valueOf(install) : null;
	if (!isMapping(mapping)) return undefined;
	return { install: mapping, pair: pairIn(mapping, key, text) };
}

/** Whether the template asks for its install script to run as root. */
export function installRoot(text: string): boolean {
	const pair = installPair(text, 'root')?.pair;
	return pair !== undefined && /^true$/i.test(scalar(valueOf(pair), text) ?? '');
}

/** The change that turns `install.root` on or off, or nothing where `install` is not a block. */
export function withInstallRoot(text: string, on: boolean): Change | undefined {
	const found = installPair(text, 'root');
	if (!found) return undefined;
	const { install, pair } = found;
	const value = pair ? valueOf(pair) : null;

	if (pair && value) {
		const lineStart = text.lastIndexOf('\n', pair.from - 1) + 1;
		const lineEnd = text.indexOf('\n', pair.to);
		const alone =
			text.slice(lineStart, pair.from).trim() === '' &&
			/^[ \t]*(#.*)?$/.test(text.slice(pair.to, lineEnd === -1 ? text.length : lineEnd));
		// Off is how the format writes a template without it: the line is not there.
		if (!on && alone && install.name === 'BlockMapping') {
			return { from: lineStart, to: lineEnd === -1 ? text.length : lineEnd + 1, insert: '' };
		}
		return { from: value.from, to: value.to, insert: String(on) };
	}
	if (!on) return { from: 0, to: 0, insert: '' };
	if (install.name !== 'BlockMapping') return undefined;

	// Before the first key, where a script of any length cannot hide it.
	const first = children(install, 'Pair')[0];
	if (!first) return undefined;
	const lineStart = text.lastIndexOf('\n', first.from - 1) + 1;
	const indent = text.slice(lineStart, first.from);
	if (indent.trim() !== '') return undefined;
	return { from: first.from, to: first.from, insert: `root: true\n${indent}` };
}

/** The text of the install script, or nothing when the template has none that can be read. */
export function installScript(text: string): string | undefined {
	const pair = installPair(text, 'script')?.pair;
	return pair ? scalar(valueOf(pair), text) : undefined;
}

/**
 * The line and column the panel's message names, as its YAML reader words them. A message
 * can name several places: the one where a thing is used is the one to fix, and otherwise
 * the last. It is a hint only, since many messages name no place at all.
 */
export function errorPlace(message: string): { line: number; column: number } | undefined {
	const places = [...message.matchAll(/(used )?at line (\d+), column (\d+)/g)];
	const match = places.find((place) => place[1] !== undefined) ?? places.at(-1);
	return match ? { line: Number(match[2]), column: Number(match[3]) } : undefined;
}
