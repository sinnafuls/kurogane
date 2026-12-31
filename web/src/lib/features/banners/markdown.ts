// The small subset of Markdown that a banner's text may use: bold, italic, code, line breaks and
// links. It only makes data, which Svelte turns into elements; whatever is not one of these stays
// text. The panel reads the marks the same way when it takes them off for a notification, in
// crates/kurogane-core/src/banners.rs.

export type Part =
	| string
	| { kind: 'bold'; parts: Part[] }
	| { kind: 'italic'; parts: Part[] }
	| { kind: 'code'; text: string }
	| { kind: 'break' }
	| { kind: 'link'; href: string; external: boolean; parts: Part[] };

/** Without the characters that embed, override or isolate a direction, which disguise text. */
export const plain = (text: string) => text.replace(/[\u202a-\u202e\u2066-\u2069]/g, '');

// Both are bounded, so that a text of any length takes time in step with it.
const CODE = /`([^`\n]+)`/y;
const LINK = /\[([^[\]\n]{1,1000})\]\(([^()\s\p{Cc}\\]{1,1000})\)/uy;

/** An https address, or a path of the panel. */
const followed = (address: string) => /^(https:\/\/[^/?#]|\/(?!\/))/i.test(address);

interface Open {
	mark: string;
	parts: Part[];
}

function push(parts: Part[], part: Part) {
	const last = parts.length - 1;
	if (typeof part === 'string' && typeof parts[last] === 'string') parts[last] += part;
	else parts.push(part);
}

export function parse(source: string): Part[] {
	const text = plain(source).replace(/\r\n?/g, '\n');
	const out: Part[] = [];
	// At most one `**` and one `*` are open, so nothing nests deeper than that.
	const open: Open[] = [];
	const top = () => open.at(-1)?.parts ?? out;
	/** Takes back the marks above the first `keep`, which were never closed: they are text. */
	const literal = (keep: number) => {
		while (open.length > keep) {
			const { mark, parts } = open.pop()!;
			const into = top();
			push(into, mark);
			for (const part of parts) push(into, part);
		}
	};
	const matched = (pattern: RegExp, at: number) => {
		pattern.lastIndex = at;
		return pattern.exec(text);
	};

	let at = 0;
	while (at < text.length) {
		const next = text[at]!;
		let taken = 1;
		if (next === '`') {
			const code = matched(CODE, at);
			if (code) {
				push(top(), { kind: 'code', text: code[1]! });
				taken = code[0].length;
			} else push(top(), next);
		} else if (next === '[') {
			const link = matched(LINK, at);
			if (link && followed(link[2]!)) {
				const href = link[2]!;
				const external = !href.startsWith('/');
				push(top(), { kind: 'link', href, external, parts: parse(link[1]!) });
				taken = link[0].length;
			} else push(top(), next);
		} else if (next === '\n') {
			literal(0);
			push(out, { kind: 'break' });
		} else if (next === '*') {
			const closes = at > 0 && !/\s/.test(text[at - 1]!);
			const italicOnTop = open.at(-1)?.mark === '*';
			const double =
				text.startsWith('**', at) && !(closes && italicOnTop && text.startsWith('***', at));
			const mark = double ? '**' : '*';
			taken = mark.length;
			const opens = /^\S/.test(text.slice(at + taken, at + taken + 1));
			const held = open.findIndex((frame) => frame.mark === mark);
			if (held >= 0 && closes && open[held]!.parts.length > 0) {
				literal(held + 1);
				const { parts } = open.pop()!;
				push(top(), { kind: double ? 'bold' : 'italic', parts });
			} else if (held < 0 && opens) open.push({ mark, parts: [] });
			else push(top(), mark);
		} else push(top(), next);
		at += taken;
	}
	literal(0);
	return out;
}
