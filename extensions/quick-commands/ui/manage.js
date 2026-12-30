'use strict';

// The chips of one server, or on the admin page those of the whole panel.
const byId = (id) => document.getElementById(id);
const list = byId('list');
const empty = byId('empty');
const add = byId('add');
const editor = byId('editor');
const problem = byId('problem');
const fields = {
	kind: byId('kind'),
	label: byId('label'),
	text: byId('text'),
	ask: byId('ask'),
	capability: byId('capability')
};

let scope = 'server';
let chips = [];
let limit = 0;
/** The chip in the editor: its id, and whether it is new. */
let editing = null;

/** A path of the panel, http or https. The module checks the same, and more. */
const opens = (address) => /^(https?:\/\/[^/?#]|\/(?![/\\]))[^\s\\]*$/i.test(address);

async function load() {
	const answer = await panel.call('chips', { scope });
	({ chips, limit } = answer);
	list.replaceChildren(...chips.map(row));
	const full = chips.length >= limit;
	empty.hidden = chips.length > 0 && !full;
	empty.textContent = full ? `That is the most: ${limit}. Remove one to add another.` : 'No chips yet.';
	add.hidden = false;
	add.disabled = full;
}

/** Does one change, shows the list as it now is, and says what went wrong. */
async function change(method, input) {
	problem.textContent = '';
	let done = true;
	try {
		await panel.call(method, input);
	} catch (error) {
		problem.textContent = error.message;
		done = false;
	}
	// Also after a refusal: someone else may have changed the list.
	await load().catch((error) => (problem.textContent = error.message));
	return done;
}

async function move(chip, up) {
	await change('move', { scope, id: chip.id, up });
	const name = up ? 'up' : 'down';
	const button = list.querySelector(`[data-id="${chip.id}"] [data-do="${name}"]`);
	const other = list.querySelector(`[data-id="${chip.id}"] [data-do="${up ? 'down' : 'up'}"]`);
	(button?.disabled ? other : button)?.focus();
}

function row(chip, at) {
	const notes = [
		chip.kind === 'link' ? 'Link' : null,
		chip.ask ? 'Asks first' : null,
		chip.capability ? `Only ${chip.capability}` : null
	].filter(Boolean);
	const actions = element('div', { className: 'actions' });
	const button = (text, name, onclick, disabled) =>
		element(
			'button',
			{
				type: 'button',
				'data-do': name,
				'aria-label': `${text} ${chip.label}`,
				disabled: Boolean(disabled),
				onclick
			},
			text
		);
	const remove = button('Remove', 'remove', () => {
		// The page cannot open a dialog, so the question stands in place of the buttons.
		const before = [...actions.childNodes];
		const keep = element(
			'button',
			{
				type: 'button',
				onclick: () => {
					actions.replaceChildren(...before);
					remove.focus();
				}
			},
			'Keep'
		);
		const sure = element(
			'button',
			{
				type: 'button',
				className: 'danger',
				onclick: async () => {
					if (editing?.id === chip.id) close();
					if (await change('remove', { scope, id: chip.id })) add.focus();
				}
			},
			`Remove ${chip.label}`
		);
		actions.replaceChildren(sure, keep);
		keep.focus();
	});
	remove.className = 'danger';
	actions.append(
		button('Up', 'up', () => move(chip, true), at === 0),
		button('Down', 'down', () => move(chip, false), at === chips.length - 1),
		button('Edit', 'edit', () => open(chip)),
		remove
	);
	return element(
		'li',
		{ 'data-id': chip.id },
		element(
			'div',
			{ className: 'about' },
			element('strong', null, chip.label),
			notes.length ? element('span', { className: 'hint' }, ` · ${notes.join(' · ')}`) : null,
			element('p', { className: 'text mono' }, chip.text)
		),
		actions
	);
}

function describe() {
	const link = fields.kind.value === 'link';
	byId('text-label').textContent = link ? 'Address' : 'Command';
	byId('text-hint').textContent = link
		? 'http, https or a path of the panel such as /account. {server_name}, {server_id}, {address}, {host} and {port} are filled in.'
		: 'One console line. {player} and {text} are asked for when the chip is pressed.';
	byId('ask-row').hidden = link;
}

function open(chip) {
	editing = chip ? { id: chip.id, create: false } : { id: newId(), create: true };
	byId('editor-title').textContent = chip ? `Edit ${chip.label}` : 'Add a chip';
	fields.kind.value = chip?.kind ?? 'command';
	fields.label.value = chip?.label ?? '';
	fields.text.value = chip?.text ?? '';
	fields.ask.checked = chip?.ask ?? false;
	fields.capability.value = chip?.capability ?? '';
	byId('capability-row').hidden = scope !== 'panel';
	describe();
	problem.textContent = '';
	editor.hidden = false;
	fields.label.focus();
}

/** A new chip's key is made here, so that two people who add never write to the same one. */
function newId() {
	const bytes = crypto.getRandomValues(new Uint8Array(12));
	return Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');
}

function close() {
	editing = null;
	editor.hidden = true;
}

async function save() {
	const button = byId('save');
	if (!editing || button.ariaDisabled === 'true') return;
	const kind = fields.kind.value;
	const text = fields.text.value;
	if (kind === 'link' && !opens(text.trim())) {
		problem.textContent = 'Use an address that starts with http://, https:// or one /.';
		return fields.text.focus();
	}
	button.ariaDisabled = 'true';
	const done = await change('save', {
		scope,
		...editing,
		kind,
		label: fields.label.value,
		text,
		ask: fields.ask.checked,
		capability: fields.capability.value.trim()
	});
	button.ariaDisabled = null;
	if (done) {
		close();
		add.focus();
	}
}

add.addEventListener('click', () => open());
fields.kind.addEventListener('change', describe);
byId('save').addEventListener('click', save);
byId('cancel').addEventListener('click', () => {
	close();
	problem.textContent = '';
	add.focus();
});
// A sandboxed frame may not submit forms, so the keys are handled here.
editor.addEventListener('keydown', (event) => {
	if (event.key === 'Escape') byId('cancel').click();
	if (event.key === 'Enter' && event.target.matches('input') && !event.isComposing) save();
});

panel.ready(async ({ slot, person }) => {
	fitHeight(byId('page'), 100000);
	scope = slot === 'admin.page' ? 'panel' : 'server';
	byId('about').textContent =
		scope === 'panel'
			? 'Chips that every server shows under its console, or every server with a capability.'
			: 'Chips under this server’s console. Everyone who may use the console can press them.';
	// The module refuses anyway; this only keeps controls that cannot work off the page.
	if (scope === 'server' && !person?.permissions?.includes('console.write')) {
		empty.textContent = 'You need the permission to use the console of this server.';
		return;
	}
	await load().catch((error) => {
		empty.hidden = true;
		problem.textContent = error.message;
	});
});
