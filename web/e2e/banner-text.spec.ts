// The parser of a banner's text, with what someone hostile would type. It only makes data, which
// Svelte turns into elements, so nothing here needs a page.
import { expect, test } from '@playwright/test';
import { parse, type Part } from '../src/lib/features/banners/markdown';

/** The parts in a short form: `b(…)`, `i(…)`, `code(…)`, `a[href](…)`, `/`. */
function short(parts: Part[]): string {
	return parts
		.map((part) => {
			if (typeof part === 'string') return part;
			if (part.kind === 'break') return '/';
			if (part.kind === 'code') return `code(${part.text})`;
			if (part.kind === 'link') return `a[${part.href}](${short(part.parts)})`;
			return `${part.kind[0]}(${short(part.parts)})`;
		})
		.join('');
}

test('the marks of the subset become parts, and all else stays text', ({}, info) => {
	test.skip(info.project.name !== 'desktop', 'Nothing here depends on the screen');
	const cases: [string, string][] = [
		['**Back** *soon*, run `stop`\nthen wait', 'b(Back) i(soon), run code(stop)/then wait'],
		['***both*** and **a *b* c**', 'b(i(both)) and b(a i(b) c)'],
		['2 * 3 * 4, **open\n*line', '2 * 3 * 4, **open/*line'],
		[
			'[**s**](https://a.test/x?q=1) [me](/account)',
			'a[https://a.test/x?q=1](b(s)) a[/account](me)'
		],
		['`<b>` `**no**` [`c`](/x)', 'code(<b>) code(**no**) a[/x](code(c))']
	];
	for (const [text, expected] of cases) expect(short(parse(text)), text).toBe(expected);
	expect(parse('[out](https://a.test) [in](/account)')).toMatchObject([
		{ external: true },
		' ',
		{ external: false }
	]);
});

test('hostile text makes no element and no link', ({}, info) => {
	test.skip(info.project.name !== 'desktop', 'Nothing here depends on the screen');
	for (const text of [
		'<img src=x onerror=alert(1)><script>alert(1)</script>&lt;b&gt;',
		'[x](javascript:alert(1))',
		'[x](JavaScript:alert)',
		'[x](data:text/html,hi)',
		'[x](http://a.test)',
		'[x](//evil.test)',
		'[x](/\\evil.test)',
		'[x](\\\\evil.test)',
		'[x](/\t/evil.test)',
		'[x](/a b)',
		'[x](https:evil.test)',
		'[x](https:///evil.test)',
		'[x](evil.test)',
		'![x](javascript:alert)'
	]) {
		expect(parse(text), JSON.stringify(text)).toEqual([text]);
	}
	// Characters that turn text around are dropped, in words and in addresses.
	expect(short(parse('\u202egnp.exe\u202c [\u2067a\u2069](/\u202eb)'))).toBe('gnp.exe a[/b](a)');
});

test('neither deep nesting nor length hangs it', ({}, info) => {
	test.skip(info.project.name !== 'desktop', 'Nothing here depends on the screen');
	const depth = (parts: Part[]): number =>
		parts.reduce<number>(
			(most, part) =>
				typeof part === 'object' && 'parts' in part ? Math.max(most, 1 + depth(part.parts)) : most,
			0
		);
	const started = Date.now();
	for (const piece of ['**a *b ', '*', '**', '[', '[x](', '`', '*[', 'a* ', '[a](/b)']) {
		expect(depth(parse(piece.repeat(100_000))), piece).toBeLessThanOrEqual(3);
	}
	expect(Date.now() - started).toBeLessThan(20_000);
});
