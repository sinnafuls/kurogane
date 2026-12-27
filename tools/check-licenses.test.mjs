import assert from 'node:assert/strict';
import { test } from 'node:test';
import { compatible } from './check-licenses.mjs';

test('licence expressions', () => {
	for (const good of ['MIT', 'OFL-1.1', 'GPL-2.0-only OR MIT', '(MIT OR GPL-2.0-only) AND ISC']) {
		assert.ok(compatible(good), good);
	}
	for (const bad of ['GPL-2.0-only', 'MIT AND SSPL-1.0', 'Unknown', 'SEE LICENSE IN LICENSE', '']) {
		assert.ok(!compatible(bad), bad);
	}
});
