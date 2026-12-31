'use strict';

// What is shown, planned and over, and the form that makes and changes one.
const byId = (id) => document.getElementById(id);
const list = byId('list');
const empty = byId('empty');
const add = byId('add');
const editor = byId('editor');
const problem = byId('problem');
const FIELDS = ['kind', 'title', 'text', 'audience', 'from', 'until'];
const KINDS = { info: 'Information', warning: 'Warning', maintenance: 'Maintenance' };
const YEAR_MS = 366 * 24 * 60 * 60 * 1000;
const when = new Intl.DateTimeFormat('en-GB', { dateStyle: 'medium', timeStyle: 'short' });

let choices = { nodes: [], templates: [] };
/** The banner in the editor, as the panel has it, or an empty object for a new one. */
let editing = null;

const two = (number) => String(number).padStart(2, '0');

/** What a `datetime-local` field holds for a moment, in the browser's time zone. */
function local(date) {
	const day = `${date.getFullYear()}-${two(date.getMonth() + 1)}-${two(date.getDate())}`;
	return `${day}T${two(date.getHours())}:${two(date.getMinutes())}`;
}

/** The moment of a field, or an empty text. One that was not touched keeps its seconds. */
function moment(value, held) {
	if (!value) return '';
	if (held && local(new Date(held)) === value) return held;
	return new Date(value).toISOString();
}

function audienceName(audience) {
	if (audience.to === 'all') return 'Everyone';
	const [of, what] =
		audience.to === 'node' ? [choices.nodes, 'Node'] : [choices.templates, 'Template'];
	const found = of.find((one) => one.id === audience.id);
	return `${what} ${found ? found.name : 'that is gone'}`;
}

function fillAudiences() {
	const group = (label, to, of) =>
		element(
			'optgroup',
			{ label },
			...of.map((one) => element('option', { value: `${to}:${one.id}` }, one.name))
		);
	byId('audience').replaceChildren(
		element('option', { value: 'all' }, 'Everyone'),
		group('Nodes', 'node', choices.nodes),
		group('Templates', 'template', choices.templates)
	);
}

async function load() {
	const answer = await panel.call('load');
	choices = answer.choices;
	const now = Date.now();
	const sections = [
		['Shown now', (b) => Date.parse(b.from) <= now && Date.parse(b.until) > now],
		['Planned', (b) => Date.parse(b.from) > now],
		['Over', (b) => Date.parse(b.until) <= now]
	];
	list.replaceChildren(
		...sections.flatMap(([title, is]) => {
			const of = answer.banners.filter(is);
			// The next to begin comes first.
			if (title === 'Planned') of.reverse();
			if (!of.length) return [];
			const rows = of.map((banner) => row(banner, title === 'Shown now'));
			return [element('h3', null, title), element('ul', { 'aria-label': title }, ...rows)];
		})
	);
	empty.hidden = answer.banners.length > 0;
	empty.textContent = 'Nothing has been announced yet.';
	add.hidden = false;
}

/** Shows the list as it now is, and says what went wrong. */
const reload = () => load().catch((error) => (problem.textContent = error.message));

function row(banner, shown) {
	const actions = element('div', { className: 'actions' });
	const button = (text, onclick) =>
		element(
			'button',
			{ type: 'button', 'aria-label': `${text} ${banner.title}`, onclick },
			text
		);
	const remove = button('Delete', () => {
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
					problem.textContent = '';
					try {
						await panel.call('remove', { id: banner.id });
						if (editing?.id === banner.id) close();
					} catch (error) {
						problem.textContent = error.message;
					}
					await reload();
					add.focus();
				}
			},
			`Delete ${banner.title}`
		);
		actions.replaceChildren(element('span', null, 'Delete it?'), sure, keep);
		keep.focus();
	});
	remove.className = 'danger';
	const end = button('End now', async () => {
		problem.textContent = '';
		// Never before it began, whatever this computer's clock says.
		const until = new Date(Math.max(Date.now(), Date.parse(banner.from) + 1000)).toISOString();
		try {
			await panel.call('save', { ...banner, until });
		} catch (error) {
			problem.textContent = error.message;
		}
		await reload();
		add.focus();
	});
	actions.append(
		button('Edit', () => open(banner)),
		...(shown ? [end] : []),
		remove
	);
	const notes = [
		KINDS[banner.kind],
		audienceName(banner.audience),
		banner.notify ? 'Notification' : null
	].filter(Boolean);
	return element(
		'li',
		null,
		element(
			'div',
			{ className: 'about' },
			element('strong', null, element('bdi', null, banner.title)),
			element('span', { className: 'hint' }, ` · ${notes.join(' · ')}`),
			element('p', { className: 'text' }, banner.text),
			element(
				'p',
				{ className: 'hint' },
				when.formatRange(new Date(banner.from), new Date(banner.until))
			)
		),
		actions
	);
}

/** Puts each error beside its field, and the focus on the first. */
function show(errors) {
	let first = null;
	for (const name of FIELDS) {
		const error = errors[name] ?? '';
		byId(`${name}-error`).textContent = error;
		byId(name).setAttribute('aria-invalid', String(Boolean(error)));
		if (error) first ??= byId(name);
	}
	first?.focus();
}

function open(banner) {
	editing = banner ?? {};
	byId('editor-title').textContent = banner ? `Edit ${banner.title}` : 'New announcement';
	fillAudiences();
	const audience = banner?.audience;
	byId('kind').value = banner?.kind ?? 'info';
	byId('title').value = banner?.title ?? '';
	byId('text').value = banner?.text ?? '';
	// One whose node or template is gone is gone with it, so the value is always there.
	byId('audience').value = !audience || audience.to === 'all' ? 'all' : `${audience.to}:${audience.id}`;
	const now = new Date();
	byId('from').value = local(banner ? new Date(banner.from) : now);
	byId('until').value = local(
		banner ? new Date(banner.until) : new Date(now.getTime() + 24 * 60 * 60 * 1000)
	);
	byId('notify').checked = banner?.notify ?? false;
	show({});
	problem.textContent = '';
	editor.hidden = false;
	byId('title').focus();
}

function close() {
	editing = null;
	editor.hidden = true;
}

async function save() {
	const button = byId('save');
	if (!editing || button.ariaDisabled === 'true') return;
	const [to, id] = byId('audience').value.split(':');
	const banner = {
		id: editing.id,
		audience: id ? { to, id } : { to },
		kind: byId('kind').value,
		title: byId('title').value,
		text: byId('text').value,
		from: moment(byId('from').value, editing.from),
		until: moment(byId('until').value, editing.until),
		notify: byId('notify').checked
	};
	problem.textContent = '';
	if (banner.from && banner.until) {
		const until = Date.parse(banner.until);
		if (until <= Date.parse(banner.from)) return show({ until: 'It has to end after it starts.' });
		if (until > Date.now() + YEAR_MS) return show({ until: 'It has to end within a year.' });
	}
	button.ariaDisabled = 'true';
	try {
		const answer = await panel.call('save', banner);
		show(answer.errors ?? {});
		if (!answer.errors) {
			close();
			await reload();
			add.focus();
		}
	} catch (error) {
		problem.textContent = error.message;
	}
	button.ariaDisabled = null;
}

add.addEventListener('click', () => open());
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

panel.ready(async () => {
	fitHeight(byId('page'), 100000);
	const zone = Intl.DateTimeFormat().resolvedOptions().timeZone;
	byId('zone').textContent = `Times are in your time zone, ${zone}.`;
	await load().catch((error) => {
		empty.hidden = true;
		problem.textContent = error.message;
	});
});
