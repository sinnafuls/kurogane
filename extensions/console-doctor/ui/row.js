'use strict';

const row = document.getElementById('row');
const list = document.getElementById('findings');
const problem = document.getElementById('problem');
/** Between two questions while the page is visible. */
const EVERY_MS = 15000;
const MOST_HIGH = 160;

let shown = '';
let busy = false;
let height = -1;

/** The row is as high as what it says, and takes no room when it says nothing. */
function fit() {
	const next = Math.min(Math.ceil(row.getBoundingClientRect().height), MOST_HIGH);
	if (next === height) return;
	height = next;
	panel.request('resize', { height }).catch(() => {});
}

function say(text) {
	problem.textContent = text;
	fit();
}

async function load() {
	try {
		const answer = await panel.call('findings');
		const text = JSON.stringify(answer);
		// Left alone when nothing changed, so that the focus stays where it is.
		if (text === shown) return;
		shown = text;
		list.replaceChildren(...answer.findings.map((one) => show(one, answer.can_dismiss)));
		say('');
	} catch (error) {
		say(error.message);
	}
}

/** One action at a time, then the findings as they are after it. */
async function act(method, id) {
	if (busy) return;
	busy = true;
	say('');
	try {
		await panel.call(method, { id });
		await load();
	} catch (error) {
		say(error.message);
	} finally {
		busy = false;
	}
}

function button(label, onclick, className) {
	return element('button', { type: 'button', onclick, className: className ?? '' }, label);
}

function show(one, canDismiss) {
	return element(
		'li',
		null,
		element(
			'p',
			{ className: 'what' },
			element('strong', null, one.title),
			' ',
			element('span', { className: 'hint' }, one.note ?? one.text)
		),
		element(
			'div',
			{ className: 'actions' },
			one.switch ? button(one.switch, () => act('switch', one.id), 'primary') : null,
			one.power ? button(one.power, () => act('restart', one.id), 'primary') : null,
			one.open
				? button(one.open.label, () =>
						panel.request('open', { url: one.open.url }).catch((e) => say(e.message))
					)
				: null,
			canDismiss ? button('Dismiss', () => act('dismiss', one.id)) : null
		)
	);
}

panel.ready(async () => {
	fit();
	new ResizeObserver(fit).observe(row);
	await load();
	setInterval(() => {
		if (!document.hidden && !busy) load();
	}, EVERY_MS);
	document.addEventListener('visibilitychange', () => {
		if (!document.hidden) load();
	});
});
