// What the form that creates a server checks before it asks the panel, by the panel's rules.
import type { TemplateVariable } from '#lib/api/panel.js';

const MIB = 1024 ** 2;
const GIB = 1024 ** 3;

export type LimitKind = 'memory' | 'cpu' | 'disk';

interface LimitRule {
	/** The field's name in the request, which a 422 uses too. */
	field: string;
	/** What one of the typed unit is in the unit the panel takes. */
	unit: number;
	min: number;
	max: number;
	ask: string;
	range: string;
}

/** Memory and disk are typed in GB and sent in bytes; CPU is typed in cores and sent in percent. */
export const limitRules: Record<LimitKind, LimitRule> = {
	memory: {
		field: 'limits.memory_bytes',
		unit: GIB,
		min: 128 * MIB,
		max: 1024 * GIB,
		ask: 'Enter the memory in GB, such as 4 or 0.5.',
		range: 'Use from 0.125 to 1024 GB.'
	},
	cpu: {
		field: 'limits.cpu_percent',
		unit: 100,
		min: 10,
		max: 51_200,
		ask: 'Enter the number of cores, such as 2 or 0.5.',
		range: 'Use from 0.1 to 512 cores.'
	},
	disk: {
		field: 'limits.disk_bytes',
		unit: GIB,
		min: 256 * MIB,
		max: 100 * 1024 * GIB,
		ask: 'Enter the disk space in GB, such as 20.',
		range: 'Use from 0.25 to 102400 GB.'
	}
};

/** The sliders, in the typed unit. `max` is for when it is not known what the node has. */
const sliders: Record<LimitKind, { min: number; step: number; max: number }> = {
	memory: { min: 1, step: 0.5, max: 16 },
	cpu: { min: 0.5, step: 0.5, max: 8 },
	disk: { min: 5, step: 5, max: 100 }
};

/** A slider's range on a node that has `available`, in the unit the panel takes. */
export function sliderRange(kind: LimitKind, available: number | null | undefined) {
	const { min, step, max } = sliders[kind];
	if (!available) return { min, max, step };
	const { unit, max: most } = limitRules[kind];
	const whole = Math.floor(Math.min(available, most) / unit / step) * step;
	return { min, max: Math.max(min + step, whole), step };
}

/** A limit as typed, in the unit the panel takes, or what is wrong with it. */
export function parseLimit(kind: LimitKind, text: string): { value: number } | { error: string } {
	const rule = limitRules[kind];
	const typed = text.trim();
	if (!/^\d+(\.\d+)?$/.test(typed)) return { error: rule.ask };
	const value = Math.round(Number(typed) * rule.unit);
	if (value < rule.min || value > rule.max) return { error: rule.range };
	return { value };
}

/** The most the panel takes for one value, and for a startup command, in bytes. */
export const MAX_VALUE_BYTES = 32 * 1024;

const encoder = new TextEncoder();

/** Whether a text is more than the panel takes for one value or for a command. */
export function tooLong(text: string): boolean {
	// No text is more bytes than three times its length, so most are never encoded.
	return text.length * 3 > MAX_VALUE_BYTES && encoder.encode(text).length > MAX_VALUE_BYTES;
}

/** What is wrong with a variable's value, in the panel's own words, or nothing. */
export function checkVariable(variable: TemplateVariable, value: string): string | undefined {
	// eslint-disable-next-line no-control-regex
	if (/[\u0000-\u001f\u007f-\u009f]/.test(value)) return 'Use one line without control characters.';
	if (tooLong(value)) return 'This is too long.';
	if (variable.optional && value === '') return undefined;
	const rules = variable.rules;
	// A pattern is left to the panel, whose regular expressions differ from the browser's.
	if (rules.type === 'string') {
		const length = [...value].length;
		if (length < rules.min) {
			return rules.min === 1 ? 'This cannot be empty.' : `Use at least ${rules.min} characters.`;
		}
		return length > rules.max ? `Use at most ${rules.max} characters.` : undefined;
	}
	if (rules.type === 'integer') {
		const number = /^[+-]?\d+$/.test(value) ? Number(value) : NaN;
		const fits = Number.isSafeInteger(number) && number >= rules.min && number <= rules.max;
		return fits ? undefined : `Use a whole number from ${rules.min} to ${rules.max}.`;
	}
	if (rules.type === 'number') {
		const number = /^[+-]?(\d+\.?\d*|\.\d+)$/.test(value) ? Number(value) : NaN;
		const fits = number >= rules.min && number <= rules.max;
		return fits ? undefined : `Use a number from ${rules.min} to ${rules.max}.`;
	}
	if (rules.type === 'choice') {
		return rules.options.includes(value) ? undefined : 'Choose one of the options.';
	}
	const [yes, no] = rules.digits ? ['1', '0'] : ['true', 'false'];
	if (value === yes) return undefined;
	if (value !== no) return `Use ${yes} or ${no}.`;
	return rules.must_be_true ? 'You have to accept this.' : undefined;
}

export interface TextPart {
	text: string;
	/** Present when this part is a web address. */
	href?: string;
}

/** A template's text with its web addresses set apart, so they can be shown as links. */
export function withLinks(text: string): TextPart[] {
	const parts: TextPart[] = [];
	let at = 0;
	for (const match of text.matchAll(/https?:\/\/[^\s<>"']+/g)) {
		// A full stop or a bracket after an address ends the sentence, not the address.
		const url = match[0].replace(/[.,;:!?)\]]+$/, '');
		if (match.index > at) parts.push({ text: text.slice(at, match.index) });
		parts.push({ text: url, href: url });
		at = match.index + url.length;
	}
	if (at < text.length) parts.push({ text: text.slice(at) });
	return parts;
}

/** Ports, lowest first, as text such as "25567–25570, 27015", with at most `most` runs. */
export function portsText(ports: number[], most = 4): string {
	const runs: [number, number][] = [];
	for (const port of ports) {
		const last = runs.at(-1);
		if (last && port === last[1] + 1) last[1] = port;
		else runs.push([port, port]);
	}
	const shown = runs
		.slice(0, most)
		.map(([from, to]) => (from === to ? `${from}` : `${from}–${to}`));
	return shown.join(', ') + (runs.length > most ? ' and more' : '');
}

/** A key that tells the panel two requests are the same one, sent again. */
export function newKey(): string {
	const bytes = crypto.getRandomValues(new Uint8Array(16));
	return Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');
}
