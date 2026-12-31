'use strict';

const byId = (id) => document.getElementById(id);
const about = byId('about');
const add = byId('add');
const links = byId('links');
const editor = byId('editor');
const hook = byId('hook');
const problem = byId('problem');
const done = byId('done');
const fields = {
	url: byId('url'),
	branch: byId('branch'),
	folder: byId('folder'),
	subfolder: byId('subfolder'),
	onPush: byId('on-push'),
	after: byId('after'),
	command: byId('command')
};

let can = {};
let all = [];
/** The link in the editor: its id, or null for a new one. */
let editing = null;
/** The previews that are shown, by link. */
const previews = new Map();
let busy = false;

/** Long work answers `working`: the same is asked again until it is done. */
async function ask(method, input) {
	for (;;) {
		const answer = await panel.call(method, input);
		if (!answer?.working) return answer;
		done.textContent = 'Reading the repository…';
		await new Promise((resolve) => setTimeout(resolve, 1000));
	}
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
		done.textContent = '';
		problem.textContent = error.message;
		// Why a link stopped is kept on it.
		await load().catch(() => {});
	} finally {
		busy = false;
		button.ariaDisabled = null;
	}
}

const short = (commit) => commit.slice(0, 7);
const when = (at) => new Date(at).toLocaleString();
const card = (id) => links.querySelector(`[data-id="${id}"]`);
const focusIn = (id, name) => card(id)?.querySelector(`[data-do="${name}"]`)?.focus();

function stateOf(link) {
	if (link.problem) return ['bad', 'Stopped by a problem'];
	if (link.public_key && !link.host_confirmed) return ['wait', 'Host not confirmed'];
	if (link.waiting) return ['wait', 'Update waiting'];
	if (link.commit) return ['good', 'Deployed'];
	return ['none', 'Not deployed'];
}

function button(text, name, run, more) {
	const made = element('button', { type: 'button', 'data-do': name, ...more }, text);
	made.addEventListener('click', () => run(made));
	return made;
}

function fact(term, ...value) {
	return [element('dt', null, term), element('dd', null, ...value)];
}

function readOnly(label, value) {
	const area = element('textarea', { className: 'mono', readOnly: true, rows: 3, value });
	area.addEventListener('focus', () => area.select());
	return element('label', null, label, area);
}

function paths(title, list, more, warn) {
	if (!list.length) return null;
	const count = list.length + more;
	return element(
		'div',
		null,
		element('h3', { className: warn ? 'warn' : '' }, `${title} (${count})`),
		element(
			'ul',
			{ className: 'files mono', tabIndex: 0, 'aria-label': title },
			...list.map((path) => element('li', null, path)),
			more ? element('li', null, `and ${more} more`) : null
		)
	);
}

const REASONS = { link: 'a link', submodule: 'a submodule', lfs: 'stored with Git LFS' };

function previewOf(link, seen) {
	const differs = seen.added.length || seen.changed.length || seen.removed.length;
	const actions = element('div', { className: 'actions' });
	if (differs && can.deploy) {
		actions.append(
			button('Back up and deploy', 'deploy', (self) => once(self, () => deploy(link, seen)), {
				className: 'primary'
			})
		);
	}
	actions.append(
		button('Close', 'close', () => {
			previews.delete(link.id);
			show();
			focusIn(link.id, 'preview');
		})
	);
	const by = `${short(seen.commit)} by ${seen.author || 'someone unnamed'}, ${when(seen.at)}`;
	const note = !differs
		? 'The folder is as the repository has it. There is nothing to deploy.'
		: !can.deploy
			? 'Deploying takes more permissions than you have.'
			: 'A backup is made first. The server is not stopped.';
	return element(
		'section',
		{ className: 'body', 'aria-label': 'What a deploy would change' },
		element(
			'div',
			null,
			element('h3', { tabIndex: -1, 'data-do': 'seen' }, seen.subject || 'No message'),
			element('p', { className: 'hint' }, by)
		),
		paths('Edited on the server, and would be replaced or removed', seen.edited, seen.more.edited, true),
		paths('Added', seen.added, seen.more.added),
		paths('Changed', seen.changed, seen.more.changed),
		paths('Removed', seen.removed, seen.more.removed),
		paths(
			'Left out',
			seen.left_out.map((out) => `${out.path} (${REASONS[out.reason] ?? out.reason})`),
			seen.more.left_out
		),
		element('p', { className: 'hint' }, note),
		actions
	);
}

async function preview(link) {
	previews.delete(link.id);
	show();
	const seen = await ask('preview', { id: link.id });
	done.textContent = '';
	previews.set(link.id, seen);
	await load();
	focusIn(link.id, 'seen');
}

async function deploy(link, seen) {
	let change;
	try {
		change = await ask('deploy', { id: link.id, digest: seen.digest });
	} catch (error) {
		// What is confirmed next is what is there now.
		previews.delete(link.id);
		throw error;
	}
	previews.delete(link.id);
	done.textContent = change
		? 'The deploy has begun. Its progress is shown above this page.'
		: 'There was nothing to change.';
	await load();
	focusIn(link.id, 'preview');
	if (change) follow(link.id, seen.commit);
}

/** Reads the links again until the deploy has been recorded, for a while. */
async function follow(id, commit, left = 40) {
	await new Promise((resolve) => setTimeout(resolve, 3000));
	const found = all.find((link) => link.id === id);
	if (!left || !found || found.commit === commit) return;
	if (!busy && !previews.size) await load().catch(() => {});
	follow(id, commit, left - 1);
}

function removal(link, actions) {
	const before = [...actions.childNodes];
	// The page cannot open a dialog, so the question stands in place of the buttons.
	const keep = button('Keep', 'keep', () => {
		actions.replaceChildren(...before);
		focusIn(link.id, 'remove');
	});
	const sure = button(
		'Remove the link, keep the files',
		'sure',
		(self) =>
			once(self, async () => {
				await panel.call('remove', { id: link.id });
				previews.delete(link.id);
				if (editing === link.id) close();
				await load();
				done.textContent = 'The link was removed. Its files stay.';
				add.focus();
			}),
		{ className: 'danger' }
	);
	actions.replaceChildren(sure, keep);
	keep.focus();
}

function linkCard(link) {
	const [kind, words] = stateOf(link);
	const facts = [
		fact('Branch', element('span', { className: 'mono' }, link.branch)),
		fact(
			'Folder',
			element('span', { className: 'mono' }, link.folder || 'The whole server'),
			link.subfolder ? ` from ${link.subfolder}` : ''
		),
		fact(
			'On a push',
			{ nothing: 'Nothing', check: 'Show what is new', deploy: 'Deploy it' }[link.on_push]
		),
		fact(
			'Afterwards',
			!link.after ? 'Nothing' : link.after.kind === 'restart' ? 'Restart' : `Command ${link.after.value}`
		),
		fact(
			'Deployed',
			link.commit
				? `${short(link.commit)}${link.deployed_at ? `, ${when(link.deployed_at)}` : ''}`
				: 'Never'
		),
		link.waiting ? fact('Waiting', short(link.waiting)) : [],
		link.host_key ? fact('Host key', element('span', { className: 'mono' }, link.host_key)) : []
	].flat();

	const actions = element('div', { className: 'actions' });
	if (link.host_key && !link.host_confirmed && can.write) {
		actions.append(
			button('Confirm the host key', 'confirm', (self) =>
				once(self, async () => {
					await panel.call('confirm_host', { id: link.id, host_key: link.host_key });
					await load();
					done.textContent = 'The host key is confirmed.';
					focusIn(link.id, 'preview');
				})
			)
		);
	}
	actions.append(
		button('Look for changes', 'preview', (self) => once(self, () => preview(link)))
	);
	if (can.write) {
		actions.append(
			button('Edit', 'edit', () => open(link)),
			button('New webhook secret', 'secret', (self) =>
				once(self, async () => {
					showHook(await panel.call('new_secret', { id: link.id }));
				})
			),
			button('Remove', 'remove', () => removal(link, actions), { className: 'danger' })
		);
	}

	const seen = previews.get(link.id);
	return element(
		'article',
		{ className: 'panel', 'data-id': link.id, 'aria-label': link.url },
		element(
			'div',
			{ className: 'head' },
			element('h2', { className: 'grow mono' }, link.url),
			element('span', { className: `state ${kind}` }, words)
		),
		element(
			'div',
			{ className: 'body' },
			link.problem ? element('p', { className: 'error' }, link.problem) : null,
			element('dl', null, ...facts),
			link.public_key ? readOnly('Deploy key (add it without write access)', link.public_key) : null,
			actions
		),
		seen ? previewOf(link, seen) : null
	);
}

function show() {
	links.replaceChildren(...all.map(linkCard));
}

async function load() {
	const answer = await panel.call('list');
	all = answer.links;
	can = answer.can;
	show();
	about.textContent = all.length
		? 'Folders of this server that follow a branch of a repository.'
		: 'No repository is linked.';
	add.hidden = !can.write || all.length >= 5;
}

function showHook(made) {
	byId('hook-url').value = made.url;
	byId('hook-secret').value = made.secret;
	hook.hidden = false;
	byId('hook-title').focus();
}

function hideHook() {
	byId('hook-secret').value = '';
	hook.hidden = true;
	add.focus();
}

function describe() {
	byId('command-row').hidden = fields.after.value !== 'command';
}

function open(link) {
	editing = link?.id ?? null;
	byId('editor-title').textContent = link ? 'Change the link' : 'Link a repository';
	fields.url.value = link?.url ?? '';
	fields.branch.value = link?.branch ?? 'main';
	fields.folder.value = link?.folder ?? '';
	fields.subfolder.value = link?.subfolder ?? '';
	fields.onPush.value = link?.on_push ?? 'nothing';
	fields.after.value = link?.after?.kind ?? '';
	fields.command.value = link?.after?.value ?? '';
	describe();
	problem.textContent = '';
	editor.hidden = false;
	fields.url.focus();
}

function close() {
	editing = null;
	editor.hidden = true;
}

function save(self) {
	return once(self, async () => {
		const kind = fields.after.value;
		const after = !kind ? null : kind === 'command' ? { kind, value: fields.command.value } : { kind };
		const link = {
			...(editing ? { id: editing } : {}),
			url: fields.url.value,
			branch: fields.branch.value,
			folder: fields.folder.value,
			subfolder: fields.subfolder.value,
			on_push: fields.onPush.value,
			after
		};
		const saved = await panel.call('save', { link });
		previews.delete(saved.id);
		close();
		await load();
		done.textContent = 'The link is saved.';
		if (saved.hook) showHook(saved.hook);
		else focusIn(saved.id, 'preview');
	});
}

add.addEventListener('click', () => open());
fields.after.addEventListener('change', describe);
byId('save').addEventListener('click', (event) => save(event.currentTarget));
byId('cancel').addEventListener('click', () => {
	close();
	problem.textContent = '';
	add.focus();
});
byId('hook-done').addEventListener('click', hideHook);
for (const id of ['hook-url', 'hook-secret']) {
	byId(id).addEventListener('focus', (event) => event.currentTarget.select());
}
// A sandboxed frame may not submit forms, so the keys are handled here.
editor.addEventListener('keydown', (event) => {
	if (event.key === 'Enter' && event.target.tagName === 'INPUT') {
		event.preventDefault();
		save(byId('save'));
	} else if (event.key === 'Escape') {
		byId('cancel').click();
	}
});

panel.ready(async () => {
	fitHeight(byId('page'), 20000);
	try {
		await load();
	} catch (error) {
		about.textContent = '';
		problem.textContent = error.message;
	}
});
