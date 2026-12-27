import { entryText } from './format.js';
import type { ConsoleEntry } from './types.js';

/** Saves the output held by this page as a text file. */
export function downloadLog(name: string, entries: ConsoleEntry[]): void {
	const text = entries.map(entryText).join('\n') + '\n';
	const url = URL.createObjectURL(new Blob([text], { type: 'text/plain' }));
	const link = document.createElement('a');
	link.href = url;
	link.download = `${name.replace(/[^\w.-]+/g, '-') || 'server'}-console.log`;
	link.click();
	URL.revokeObjectURL(url);
}
