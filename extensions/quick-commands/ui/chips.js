'use strict';

const row = document.getElementById('row');
const chipList = document.getElementById('chips');
const ask = document.getElementById('ask');
const note = document.getElementById('note');
/** The open form's way out. */
let cancel = null;

function say(text, failed) {
	note.textContent = text;
	note.classList.toggle('error', Boolean(failed));
	note.classList.toggle('hint', !failed);
}

function close(back) {
	ask.hidden = true;
	row.append(note);
	ask.replaceChildren();
	chipList.hidden = false;
	say('');
	back.focus();
}

/** Sends once: a second click while the first is under way does nothing. */
async function send(chip, values, button) {
	// Not `disabled`, which would take the keyboard's focus away.
	if (button.ariaDisabled === 'true') return false;
	button.ariaDisabled = 'true';
	say('');
	try {
		const { line } = await panel.call('run', { scope: chip.scope, id: chip.id, values });
		panel.request('toast', { text: `Sent: ${line}` }).catch(() => {});
		return true;
	} catch (error) {
		say(error.message, true);
		return false;
	} finally {
		button.ariaDisabled = null;
	}
}

/** The form for placeholders and the question of "ask first", in place of the chips. */
async function open(chip, button) {
	const inputs = {};
	const fields = element('div', { className: 'fields' });
	const submit = element('button', { type: 'button', className: 'primary' }, 'Send');
	const go = async () => {
		const values = {};
		for (const [name, input] of Object.entries(inputs)) values[name] = input.value;
		if (await send(chip, values, submit)) close(button);
	};
	submit.addEventListener('click', go);

	for (const name of chip.fields) {
		const input = element('input', {
			id: `field-${name}`,
			type: 'text',
			className: 'mono',
			autocomplete: 'off',
			spellcheck: false,
			autocapitalize: 'off',
			maxLength: name === 'player' ? 17 : 200,
			// A sandboxed frame may not submit forms, so Enter is handled here.
			onkeydown: (event) => {
				if (event.key === 'Enter' && !event.isComposing) go();
			}
		});
		inputs[name] = input;
		const label = element(
			'label',
			{ htmlFor: input.id },
			name === 'player' ? 'Player' : 'Text'
		);
		fields.append(element('div', null, label, input));
	}

	cancel = element('button', { type: 'button', onclick: () => close(button) }, 'Cancel');
	ask.replaceChildren(
		element(
			'p',
			{ className: 'what', id: 'ask-what' },
			element('strong', null, chip.label),
			' ',
			element('span', { className: 'hint mono' }, chip.command)
		),
		fields,
		// The message stands beside the buttons: below them it would be past the 160 px.
		element('div', { className: 'actions' }, submit, cancel, note)
	);
	chipList.hidden = true;
	ask.hidden = false;
	say('');
	(Object.values(inputs)[0] ?? submit).focus();

	if (inputs.player) {
		// Without the list, the field is one to type in.
		const { names } = await panel.call('players').catch(() => ({ names: null }));
		if (!inputs.player.isConnected) return;
		if (Array.isArray(names) && names.length) {
			const options = names.map((name) => element('option', { value: name }));
			fields.append(element('datalist', { id: 'players' }, ...options));
			inputs.player.setAttribute('list', 'players');
			inputs.player.placeholder = 'Pick or type';
		} else {
			inputs.player.placeholder = 'Type a name';
		}
	}
}

async function press(chip, button) {
	if (chip.kind === 'link') {
		if (chip.problem) return say(chip.problem, true);
		say('');
		await panel.request('open', { url: chip.url }).catch((error) => say(error.message, true));
	} else if (chip.ask || chip.fields.length) {
		await open(chip, button);
	} else {
		await send(chip, {}, button);
	}
}

function show(chip) {
	const link = chip.kind === 'link';
	// The mark says what a click does: an arrow opens a page, an ellipsis asks first.
	const mark = link ? '↗' : chip.ask || chip.fields.length ? '…' : null;
	const button = element(
		'button',
		{
			type: 'button',
			title: link ? (chip.url ?? chip.problem) : chip.command,
			onclick: () => press(chip, button)
		},
		element('span', null, chip.label),
		mark && element('span', { className: 'mark', 'aria-hidden': 'true' }, mark)
	);
	return element('li', null, button);
}

document.addEventListener('keydown', (event) => {
	if (event.key === 'Escape' && !ask.hidden) {
		cancel.click();
	}
});

panel.ready(async () => {
	fitHeight(row, 160);
	say('Loading…');
	try {
		const { chips, can_send: canSend } = await panel.call('list');
		chipList.replaceChildren(...chips.map(show));
		say(chips.length || !canSend ? '' : 'No quick commands yet. Add them on the Quick commands tab.');
		// Nothing to show to someone who cannot send and has no links: take no room.
		row.hidden = !chips.length && !canSend;
	} catch (error) {
		say(error.message, true);
	}
});
