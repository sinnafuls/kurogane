// Turns console entries into rows for the terminal.
//
// Server output is untrusted. Nothing in it reaches the terminal as it came: the text is
// parsed here into plain characters and a small set of text styles, and the rows are then
// written with escape sequences made in this file. Of what a server may send, only "select
// graphic rendition" is understood, and of that only reset, bold, dim, italic, underline
// and the sixteen foreground colours. Every other escape sequence and control character is
// dropped: cursor movement, clearing, titles, links, clipboard access, device queries,
// background and custom colours, hidden and blinking text.
import type { ConsoleEntry, ConsoleLevel, ConsoleLine } from './types.js';

export interface Layout {
	/** Columns the terminal has. */
	cols: number;
	/** The phone layout: no level column, and the time carries the level's colour. */
	compact: boolean;
	/** Leaves out a log prefix that only repeats the time and the level beside the line. */
	trim?: boolean;
}

interface Style {
	bold: boolean;
	dim: boolean;
	italic: boolean;
	underline: boolean;
	/** 30 to 37 or 90 to 97, or null for the default colour. */
	colour: number | null;
}

interface Cell {
	text: string;
	width: 1 | 2;
	style: Style;
}

const ESC = '\x1b';
const RESET = `${ESC}[0m`;
const TAB_STOP = 8;
const MIN_TEXT_COLS = 8;

const PLAIN: Style = { bold: false, dim: false, italic: false, underline: false, colour: null };

const TERTIARY = 90;
const levelColour: Record<ConsoleLevel, number> = { info: TERTIARY, warn: 33, error: 31 };
const levelLabel: Record<ConsoleLevel, string> = { info: 'INFO', warn: 'WARN', error: 'ERROR' };
const LEVEL_COLS = 5;

function paint(style: Style): string {
	const codes: number[] = [];
	if (style.bold) codes.push(1);
	if (style.dim) codes.push(2);
	if (style.italic) codes.push(3);
	if (style.underline) codes.push(4);
	if (style.colour !== null) codes.push(style.colour);
	return codes.length > 0 ? `${ESC}[${codes.join(';')}m` : '';
}

function coloured(text: string, colour: number): string {
	return `${ESC}[${colour}m${text}${RESET}`;
}

function restyle(style: Style, parameters: string): Style {
	const codes = parameters === '' ? [0] : parameters.split(';').map((code) => Number(code || 0));
	let next = style;
	for (let index = 0; index < codes.length; index++) {
		const code = codes[index];
		if (code === 0) next = PLAIN;
		else if (code === 1) next = { ...next, bold: true };
		else if (code === 2) next = { ...next, dim: true };
		else if (code === 3) next = { ...next, italic: true };
		else if (code === 4) next = { ...next, underline: true };
		else if (code === 22) next = { ...next, bold: false, dim: false };
		else if (code === 23) next = { ...next, italic: false };
		else if (code === 24) next = { ...next, underline: false };
		else if ((code >= 30 && code <= 37) || (code >= 90 && code <= 97)) {
			next = { ...next, colour: code };
		} else if (code === 39) next = { ...next, colour: null };
		// A custom colour brings its own arguments, which must not be read as codes.
		else if (code === 38 || code === 48 || code === 58) {
			index += codes[index + 1] === 2 ? 4 : codes[index + 1] === 5 ? 2 : 0;
		}
	}
	return next;
}

const inRange = (code: number, low: number, high: number) => code >= low && code <= high;

/** Skips an escape sequence that starts after the ESC at `start - 1`. */
function skipEscape(text: string, start: number): { end: number; style?: string } {
	const kind = text[start];
	if (kind === undefined) return { end: start };

	if (kind === '[') {
		let index = start + 1;
		while (index < text.length && inRange(text.charCodeAt(index), 0x30, 0x3f)) index++;
		const parameters = text.slice(start + 1, index);
		while (index < text.length && inRange(text.charCodeAt(index), 0x20, 0x2f)) index++;
		if (index >= text.length || !inRange(text.charCodeAt(index), 0x40, 0x7e)) return { end: index };
		const styled = text[index] === 'm' && /^[0-9;]*$/.test(parameters);
		return { end: index + 1, style: styled ? parameters : undefined };
	}

	// Strings such as titles and links run to a bell or a string terminator.
	if (kind === ']' || kind === 'P' || kind === 'X' || kind === '^' || kind === '_') {
		for (let index = start + 1; index < text.length; index++) {
			if (text[index] === '\x07') return { end: index + 1 };
			if (text[index] === ESC && text[index + 1] === '\\') return { end: index + 2 };
		}
		return { end: text.length };
	}

	let index = start;
	while (index < text.length && inRange(text.charCodeAt(index), 0x20, 0x2f)) index++;
	return { end: Math.min(text.length, index + 1) };
}

const wide: [number, number][] = [
	[0x1100, 0x115f],
	[0x2e80, 0x303e],
	[0x3041, 0x33ff],
	[0x3400, 0x4dbf],
	[0x4e00, 0x9fff],
	[0xa000, 0xa4cf],
	[0xac00, 0xd7a3],
	[0xf900, 0xfaff],
	[0xfe30, 0xfe4f],
	[0xff00, 0xff60],
	[0xffe0, 0xffe6],
	[0x1f300, 0x1faff],
	[0x20000, 0x3fffd]
];

const combining: [number, number][] = [
	[0x0300, 0x036f],
	[0x1ab0, 0x1aff],
	[0x1dc0, 0x1dff],
	[0x20d0, 0x20ff],
	[0xfe00, 0xfe0f],
	[0xfe20, 0xfe2f],
	[0xe0100, 0xe01ef]
];

// Invisible characters that change how text is ordered or joined. They can make a line
// read differently from what was sent, so they are dropped.
const invisible: [number, number][] = [
	[0x00ad, 0x00ad],
	[0x061c, 0x061c],
	[0x200b, 0x200f],
	[0x2028, 0x202e],
	[0x2060, 0x206f],
	[0xfeff, 0xfeff],
	[0xfff9, 0xfffb]
];

const within = (ranges: [number, number][], code: number) =>
	ranges.some(([low, high]) => code >= low && code <= high);

/** How much of a line is looked at for its level, in code units and in visible characters. */
const LEVEL_SCAN = 512;
const LEVEL_PREFIX = 160;
/** A time may stand before the first bracket, and brackets with only a time may come first. */
const STAMP_LIMIT = 40;
const LEVEL_GROUPS = 3;

const levelWords: Record<string, ConsoleLevel> = {
	INFO: 'info',
	WARN: 'warn',
	WARNING: 'warn',
	ERROR: 'error',
	SEVERE: 'error',
	FATAL: 'error',
	CRITICAL: 'error'
};

/** The start of a line as it reads on screen: no escape sequences, no control characters. */
function plainStart(text: string): string {
	const head = text.slice(0, LEVEL_SCAN);
	let out = '';
	let index = 0;
	while (index < head.length && out.length < LEVEL_PREFIX) {
		const code = head.charCodeAt(index);
		index += 1;
		if (code === 0x1b) index = skipEscape(head, index).end;
		else if (code === 0x09) out += ' ';
		else if (code < 0x20 || inRange(code, 0x7f, 0x9f) || within(invisible, code)) continue;
		else out += head[index - 1];
	}
	return out;
}

/** Digits and what dates and times are written with. */
function stampCharacter(code: number): boolean {
	return inRange(code, 0x30, 0x39) || ' -:.,/+TZ'.includes(String.fromCharCode(code));
}

function isStamp(text: string): boolean {
	let digits = false;
	for (let index = 0; index < text.length; index++) {
		const code = text.charCodeAt(index);
		if (!stampCharacter(code)) return false;
		if (inRange(code, 0x30, 0x39)) digits = true;
	}
	return digits;
}

/**
 * The level a line names in the log prefix it starts with, such as `[12:00:00 WARN]:`,
 * `[12:00:00] [Server thread/ERROR]:` or `2026-01-01 12:00:00 [INFO]`. Only the brackets
 * at the very start count, and before the one with the level there may be nothing but
 * times, so a word such as "error" in a message or a chat line gives no level. A line
 * without such a prefix has none. The text is untrusted: it is read once, character by
 * character, over a bounded length.
 */
export function lineLevel(text: string): ConsoleLevel | undefined {
	const start = plainStart(text);
	let index = 0;
	while (index < start.length && index < STAMP_LIMIT && stampCharacter(start.charCodeAt(index))) {
		index += 1;
	}

	for (let group = 0; group < LEVEL_GROUPS; group++) {
		while (start[index] === ' ') index += 1;
		if (start[index] !== '[') return undefined;
		const close = start.indexOf(']', index + 1);
		if (close < 0) return undefined;

		const inside = start.slice(index + 1, close).trim();
		// The level is the last word: after the time, or after the thread's name and a slash.
		const word = inside.slice(Math.max(inside.lastIndexOf(' '), inside.lastIndexOf('/')) + 1);
		const name = word.toUpperCase();
		if (Object.hasOwn(levelWords, name)) return levelWords[name];
		if (!isStamp(inside)) return undefined;
		index = close + 1;
	}
	return undefined;
}

/** The characters and styles of untrusted text. Tabs become spaces. */
function parse(text: string): Cell[] {
	const cells: Cell[] = [];
	let style = PLAIN;
	let column = 0;
	let index = 0;

	while (index < text.length) {
		const code = text.codePointAt(index)!;
		const character = String.fromCodePoint(code);
		index += character.length;

		if (code === 0x1b) {
			const escape = skipEscape(text, index);
			index = escape.end;
			if (escape.style !== undefined) style = restyle(style, escape.style);
		} else if (code === 0x09) {
			const spaces = TAB_STOP - (column % TAB_STOP);
			for (let count = 0; count < spaces; count++) cells.push({ text: ' ', width: 1, style });
			column += spaces;
		} else if (code === 0x0a || code === 0x0d) {
			// A line is one line. A break inside it becomes a space.
			if (cells.at(-1)?.text !== ' ') {
				cells.push({ text: ' ', width: 1, style });
				column += 1;
			}
		} else if (code < 0x20 || inRange(code, 0x7f, 0x9f) || within(invisible, code)) {
			// Dropped.
		} else if (within(combining, code)) {
			const previous = cells.at(-1);
			if (previous) previous.text += character;
		} else {
			const width = within(wide, code) ? 2 : 1;
			cells.push({ text: character, width, style });
			column += width;
		}
	}
	return cells;
}

const CYAN = 36;
const GREEN = 32;
const LINK = 94;

/** The log prefix up to the bracket with the level, as `lineLevel` reads it. */
const PREFIX = /^[\d\-:.,/+TZ ]{0,40}(?:\[[\d\-:.,/+TZ ]{1,40}\] ?){0,2}\[[^\]]{1,120}\]:? ?/;
/** The part of the server that speaks, such as `[spark]`. A name with spaces is a message. */
const SOURCE = /^\[[\w.$/-]{1,120}\]:?/;
const READY = /^Done \([\d.,]{1,12} ?m?s\)!/;
const JOINED = /^(?:System chat: )?\S{1,32} joined the game$/;
const LEFT = /^(?:System chat: )?\S{1,32} left the game$/;
const STACK = /^(?:\s+at [\w.$/@<>-]+\(|\s*\.\.\. \d+ more$|Caused by: )/;
const URL = /https?:\/\/[^\s"'<>()[\]{},]+/g;

/**
 * Colours a line by what it is for. A line that brings styles of its own keeps those. The
 * text is untrusted, so this is decoration only: nothing else depends on what it finds.
 */
function highlight(cells: Cell[], level: ConsoleLevel | undefined): Cell[] {
	if (cells.some((cell) => cell.style !== PLAIN)) return cells;
	// One code unit for each cell, so that a place in the text is a place in the cells.
	const text = cells.map((cell) => (cell.text.length === 1 ? cell.text : '\uffff')).join('');
	const colours = new Array<number | null>(cells.length).fill(null);
	const fill = (from: number, to: number, colour: number) => colours.fill(colour, from, to);

	const start = level ? (PREFIX.exec(text)?.[0].length ?? 0) : 0;
	const message = text.slice(start);
	fill(0, start, TERTIARY);
	if (level === 'warn' || level === 'error') fill(start, text.length, levelColour[level]);
	else if (STACK.test(message)) fill(start, text.length, levelColour.error);
	else if (READY.test(message) || JOINED.test(message)) fill(start, text.length, GREEN);
	else if (LEFT.test(message)) fill(start, text.length, TERTIARY);
	else {
		if (level) fill(start, start + (SOURCE.exec(message)?.[0].length ?? 0), CYAN);
		for (const link of message.matchAll(URL)) {
			fill(start + link.index, start + link.index + link[0].length, LINK);
		}
	}

	// Cells of one colour share a style, because `write` compares styles by identity.
	const styles = new Map<number, Style>();
	return cells.map((cell, index) => {
		const colour = colours[index];
		if (colour === null) return cell;
		let style = styles.get(colour);
		if (!style) styles.set(colour, (style = { ...PLAIN, colour }));
		return { ...cell, style };
	});
}

/** Breaks at spaces where it can, and anywhere where it cannot. */
function wrap(cells: Cell[], cols: number): Cell[][] {
	const rows: Cell[][] = [];
	let row: Cell[] = [];
	let used = 0;

	for (const cell of cells) {
		if (used + cell.width > cols) {
			if (cell.text === ' ') {
				rows.push(row);
				row = [];
				used = 0;
				continue;
			}
			const space = row.findLastIndex((other) => other.text === ' ');
			const carried = space >= 0 ? row.splice(space).slice(1) : [];
			rows.push(row);
			row = carried;
			used = carried.reduce((sum, other) => sum + other.width, 0);
		}
		if (used === 0 && cell.text === ' ' && rows.length > 0) continue;
		row.push(cell);
		used += cell.width;
	}
	rows.push(row);
	return rows;
}

function write(cells: Cell[]): string {
	let out = '';
	let style: Style = PLAIN;
	for (const cell of cells) {
		if (cell.style !== style) {
			out += RESET + paint(cell.style);
			style = cell.style;
		}
		out += cell.text;
	}
	return style === PLAIN ? out : out + RESET;
}

function two(value: number): string {
	return String(value).padStart(2, '0');
}

export function clock(at: number): string {
	const date = new Date(at);
	return `${two(date.getHours())}:${two(date.getMinutes())}:${two(date.getSeconds())}`;
}

export function skippedText(count: number): string {
	return count === 1 ? '1 line skipped' : `${count} lines skipped`;
}

/** A prefix that says only a time and the level, in the words our level column uses. */
const REPEATED =
	/^[\d\-:.,/+TZ ]{0,40}(?:\[[\d\-:.,/+TZ ]{1,40}\] ?){0,2}\[(?:[\d\-:.,/+TZ ]{1,40} )?(INFO|WARN|WARNING|ERROR)\]:? */i;

/** Leaves out a prefix that only repeats what stands beside the line. */
function withoutRepeat(cells: Cell[], line: ConsoleLine, layout: Layout): Cell[] {
	// A phone has no level column: only the usual level goes without saying there.
	if (!line.level || (layout.compact && line.level !== 'info')) return cells;
	// One code unit for each cell, as in `highlight`.
	const text = cells.map((cell) => (cell.text.length === 1 ? cell.text : '\uffff')).join('');
	const found = REPEATED.exec(text);
	if (!found || found[0].length === text.length) return cells;
	return levelWords[found[1].toUpperCase()] === line.level ? cells.slice(found[0].length) : cells;
}

function lineRows(line: ConsoleLine, layout: Layout): string[] {
	const time = clock(line.at);
	let prefix: string;
	let indent: number;
	if (layout.compact) {
		prefix = `${coloured(time, levelColour[line.level ?? 'info'])} `;
		indent = time.length + 1;
	} else {
		const level = line.level
			? coloured(levelLabel[line.level].padEnd(LEVEL_COLS), levelColour[line.level])
			: ' '.repeat(LEVEL_COLS);
		prefix = `${coloured(time, TERTIARY)}  ${level}  `;
		indent = time.length + 2 + LEVEL_COLS + 2;
	}

	const cols = Math.max(MIN_TEXT_COLS, layout.cols - indent);
	const hanging = ' '.repeat(indent);
	const painted = highlight(parse(line.text), line.level);
	const cells = layout.trim ? withoutRepeat(painted, line, layout) : painted;
	return wrap(cells, cols).map((row, index) => (index === 0 ? prefix : hanging) + write(row));
}

/** The terminal rows of one entry, wrapped for the layout with a hanging indent. */
export function entryRows(entry: ConsoleEntry, layout: Layout): string[] {
	if (entry.kind === 'skipped') return [coloured(`── ${skippedText(entry.count)} ──`, TERTIARY)];
	return lineRows(entry, layout);
}

export const OFFLINE_TEXT = 'container@akagane~ Server offline';

/** The row the page puts after the output of a server that is off. One row at any width. */
export function offlineRow(cols: number): string {
	return coloured(OFFLINE_TEXT.slice(0, cols), TERTIARY);
}

/** One entry as plain text, for the log download and for screen readers. */
export function entryText(entry: ConsoleEntry): string {
	if (entry.kind === 'skipped') return `(${skippedText(entry.count)})`;
	const level = entry.level ? ` ${levelLabel[entry.level]}` : '';
	const text = parse(entry.text)
		.map((cell) => cell.text)
		.join('');
	return `${clock(entry.at)}${level} ${text}`;
}

// Entries do not change once made, so their searchable text is worked out once.
const searchable = new WeakMap<ConsoleEntry, string>();

/** Whether a line contains the text searched for, as it reads on screen. Case is ignored. */
export function entryMatches(entry: ConsoleEntry, query: string): boolean {
	if (entry.kind === 'skipped') return false;
	let text = searchable.get(entry);
	if (text === undefined) {
		text = entryText(entry).toLowerCase();
		searchable.set(entry, text);
	}
	return text.includes(query.trim().toLowerCase());
}

/** Clears the terminal, its scrollback and its styles. */
export const FULL_RESET = `${ESC}c`;

/** Hides the cursor: the terminal shows output only. */
export const HIDE_CURSOR = `${ESC}[?25l`;
