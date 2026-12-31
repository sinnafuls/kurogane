'use strict';

const byId = (id) => document.getElementById(id);
const heading = byId('heading');
const map = byId('map');
const names = byId('names');
const note = byId('note');
const protocol = byId('protocol');
const port = byId('port');
const problem = byId('problem');

let ports = [];
let asking = false;

function show({ status, problem: failed }) {
	heading.textContent = status ? `Players: ${count(status)}` : 'Players';
	map.textContent = status?.map ?? '';
	names.replaceChildren(...nameItems(status?.players ?? []));
	if (status === null) note.textContent = 'This game is not asked who plays.';
	else note.textContent = failed ?? withoutNames(status);
	note.hidden = !note.textContent;
}

/** The ports that the chosen protocol can be asked at. */
function offer(chosen) {
	const udp = protocol.value === 'bedrock' || protocol.value === 'source';
	const fitting = ports.filter((own) => own.protocol === (udp ? 'udp' : 'tcp'));
	port.replaceChildren(
		element('option', { value: '', textContent: 'The primary port' }),
		...fitting.map((own) =>
			element('option', { value: String(own.port), textContent: String(own.port) })
		)
	);
	port.value = fitting.some((own) => own.port === chosen) ? String(chosen) : '';
}

protocol.addEventListener('change', () => offer(Number(port.value)));

panel.ready(async () => {
	fitHeight(byId('page'), 100000);
	let refresh;
	const start = () => {
		if (asking) refresh();
		else refresh = watch(show);
		asking = true;
	};
	byId('save').addEventListener('click', async () => {
		problem.textContent = '';
		try {
			await panel.call('save', {
				protocol: protocol.value || null,
				port: port.value ? Number(port.value) : null
			});
			start();
			panel.request('toast', { text: 'Saved.' }).catch(() => {});
		} catch (error) {
			problem.textContent = error.message;
		}
	});
	try {
		const setup = await panel.call('setup');
		ports = setup.ports;
		protocol.value = setup.choice?.protocol ?? '';
		offer(setup.choice?.port);
		byId('setup').hidden = setup.fixed || !setup.can_change;
		start();
	} catch (error) {
		note.textContent = error.message;
	}
});
