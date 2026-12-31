'use strict';

const about = document.getElementById('about');
const choose = document.getElementById('choose');
const list = document.getElementById('wipes');
const confirmation = document.getElementById('confirm');
const title = document.getElementById('confirm-title');
const summary = document.getElementById('summary');
const files = document.getElementById('files');
const run = document.getElementById('run');
const cancel = document.getElementById('cancel');
const problem = document.getElementById('problem');
const done = document.getElementById('done');

let canRun = false;
/** The wipe being looked at: its button, and the digest of the list that is shown. */
let open = null;
let busy = false;

function size(bytes) {
	const units = ['B', 'KiB', 'MiB', 'GiB'];
	let at = 0;
	while (bytes >= 1024 && at < units.length - 1) {
		bytes /= 1024;
		at++;
	}
	return `${at ? bytes.toFixed(1) : bytes} ${units[at]}`;
}

function close() {
	const back = open?.button;
	open = null;
	confirmation.hidden = true;
	back?.focus();
}

/** Asks what the wipe would remove now, and shows it. */
async function look(wipe, button) {
	const { files: found, digest } = await panel.call('preview', { wipe: wipe.id });
	open = { wipe, button, digest };
	title.textContent = wipe.title;
	const bytes = found.reduce((sum, file) => sum + file.size_bytes, 0);
	summary.textContent = !found.length
		? 'No file matches, so there is nothing to remove.'
		: `${found.length === 1 ? 'This file is' : `These ${found.length} files are`} removed (${size(bytes)}).` +
			(canRun ? '' : ' Wiping takes more permissions than you have.');
	files.replaceChildren(
		...found.map((file) =>
			element('li', null, element('span', null, file.path), element('span', null, size(file.size_bytes)))
		)
	);
	files.hidden = !found.length;
	run.hidden = !canRun || !found.length;
	confirmation.hidden = false;
}

/** One thing at a time: a second click while it is under way does nothing. */
async function once(button, work) {
	if (busy) return;
	busy = true;
	// Not `disabled`, which would take the keyboard's focus away.
	button.ariaDisabled = 'true';
	problem.textContent = '';
	done.textContent = '';
	try {
		await work();
	} catch (error) {
		problem.textContent = error.message;
	} finally {
		busy = false;
		button.ariaDisabled = null;
	}
}

function show(wipe) {
	const button = element('button', { type: 'button', 'aria-label': `Show files: ${wipe.title}` }, 'Show files');
	button.addEventListener('click', () =>
		once(button, async () => {
			await look(wipe, button);
			title.focus();
		})
	);
	const text = element('div', { className: 'about' }, element('strong', null, wipe.title), element('p', null, wipe.about));
	return element('li', null, text, button);
}

run.addEventListener('click', () =>
	once(run, async () => {
		const { wipe, button, digest } = open;
		try {
			await panel.call('run', { wipe: wipe.id, digest });
		} catch (error) {
			// The files may have changed: what is confirmed next is what is there now.
			await look(wipe, button).catch(close);
			throw error;
		}
		close();
		done.textContent = `${wipe.title} has begun. Its progress is shown above this page.`;
	})
);
cancel.addEventListener('click', close);

panel.ready(async () => {
	fitHeight(document.getElementById('page'), 20000);
	try {
		const answer = await panel.call('list');
		if (!answer.rust) {
			about.textContent = 'Wipes are for Rust servers. This server is not one.';
			return;
		}
		canRun = answer.can_run;
		list.replaceChildren(...answer.wipes.map(show));
		about.hidden = true;
		choose.hidden = false;
	} catch (error) {
		about.hidden = true;
		problem.textContent = error.message;
	}
});
