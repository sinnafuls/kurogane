// Fails when an npm package has a licence that cannot ship with AGPL-3.0-only.
// Build-time packages are checked too: several of them (Svelte, Bits UI, Tailwind) end up
// in the built web app, and package.json does not say which.
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const allowed = new Set([
	'0BSD',
	'Apache-2.0',
	'BlueOak-1.0.0',
	'BSD-2-Clause',
	'BSD-3-Clause',
	'ISC',
	'MIT',
	'MPL-2.0',
	// The fonts.
	'OFL-1.1'
]);

/** Whether an SPDX expression can be met with allowed licences only. */
export function compatible(expression) {
	const tokens = expression.match(/\(|\)|[^\s()]+/g) ?? [];
	let at = 0;
	const either = () => {
		let result = both();
		while (tokens[at] === 'OR') {
			at++;
			result = both() || result;
		}
		return result;
	};
	const both = () => {
		let result = one();
		while (tokens[at] === 'AND') {
			at++;
			result = one() && result;
		}
		return result;
	};
	const one = () => {
		const token = tokens[at++];
		if (token !== '(') return allowed.has(token);
		const result = either();
		at++;
		return result;
	};
	return either() && at === tokens.length;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
	const web = fileURLToPath(new URL('../web', import.meta.url));
	const report = JSON.parse(
		execFileSync('pnpm', ['licenses', 'list', '--json'], { cwd: web, encoding: 'utf8' })
	);
	const groups = Object.entries(report);
	// An empty report means pnpm found nothing installed, not that all is well.
	if (groups.length === 0) throw new Error('no packages found; run pnpm install in web/ first');
	const bad = groups.filter(([licence]) => !compatible(licence));
	for (const [licence, packages] of bad) {
		console.error(`${licence}: ${packages.map((p) => p.name).join(', ')}`);
	}
	if (bad.length > 0) {
		console.error('These licences are not on the list in tools/check-licenses.mjs.');
		process.exit(1);
	}
	const count = groups.reduce((sum, [, packages]) => sum + packages.length, 0);
	console.log(`npm licences ok (${count} packages)`);
}
