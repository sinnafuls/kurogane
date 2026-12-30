// Between a config value as JSON and as it is typed into a form.
import type { ConfigEntry } from '#lib/api/game.js';

export type Draft = string | boolean;

const shown = (value: unknown) => (typeof value === 'string' ? value : JSON.stringify(value));

export function toDraft(entry: ConfigEntry): Draft {
	const value: unknown = entry.value;
	if (entry.kind === 'boolean') return value === true;
	if (Array.isArray(value)) return value.map(shown).join('\n');
	return value === null ? '' : shown(value);
}

/** A number the browser can hold without changing it. */
function number(text: string): number | undefined {
	const value = Number(text);
	if (!text.trim() || !Number.isFinite(value)) return undefined;
	if (/^\s*[+-]?\d+\s*$/.test(text) && !Number.isSafeInteger(value)) return undefined;
	return value;
}

export function fromDraft(
	entry: ConfigEntry,
	draft: Draft
): { value: unknown } | { error: string } {
	if (entry.kind === 'boolean') return { value: draft };
	const text = String(draft);
	if (entry.kind === 'number') {
		const value = number(text);
		return value === undefined
			? { error: 'Enter a number. Very large ones are edited in the file.' }
			: { value };
	}
	if (entry.kind !== 'list') return { value: text };
	const before: unknown[] = Array.isArray(entry.value) ? entry.value : [];
	const lines = text === '' ? [] : text.replace(/\n$/, '').split('\n');
	// A list keeps the kind of what it held.
	if (before.length > 0 && before.every((item) => typeof item === 'number')) {
		const values = lines.map(number);
		return values.includes(undefined)
			? { error: 'Enter one number on each line.' }
			: { value: values };
	}
	if (before.length > 0 && before.every((item) => typeof item === 'boolean')) {
		return lines.every((line) => line === 'true' || line === 'false')
			? { value: lines.map((line) => line === 'true') }
			: { error: 'Enter true or false on each line.' };
	}
	return { value: lines };
}
