'use strict';

const byId = (id) => document.getElementById(id);
const send = byId('send');
const result = byId('result');

function say(text, failed) {
	result.textContent = text;
	result.className = failed ? 'error' : '';
}

async function vote() {
	// Once at a time. Not `disabled`, which would take the keyboard's focus away.
	if (send.ariaDisabled === 'true') return;
	send.ariaDisabled = 'true';
	say('Sending…');
	try {
		await panel.call('send', {
			port: Number(byId('port').value),
			token: byId('token').value.trim(),
			username: byId('username').value,
			service: byId('service').value
		});
		say('The server accepted the vote.');
	} catch (error) {
		say(error.message, true);
	} finally {
		send.ariaDisabled = null;
	}
}

send.addEventListener('click', vote);
// A sandboxed frame may not submit forms, so Enter is handled here.
byId('page').addEventListener('keydown', (event) => {
	if (event.key === 'Enter' && event.target.matches('input') && !event.isComposing) vote();
});

panel.ready(async () => {
	fitHeight(byId('page'), 100000);
	try {
		const ports = await panel.call('ports');
		byId('port').replaceChildren(
			...ports.map((port) => element('option', { value: port, textContent: port }))
		);
		// NuVotifier's usual port, when the server has it.
		if (ports.includes(8192)) byId('port').value = '8192';
	} catch (error) {
		say(error.message, true);
	}
});
