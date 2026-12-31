'use strict';

const row = document.getElementById('row');
const count_ = document.getElementById('count');
const map = document.getElementById('map');
const toggle = document.getElementById('toggle');
const names = document.getElementById('names');
const note = document.getElementById('note');

let open = false;

function paint() {
	toggle.textContent = open ? 'Hide names' : 'Show names';
	toggle.ariaExpanded = String(open);
	names.hidden = !open || toggle.hidden;
}

toggle.addEventListener('click', () => {
	open = !open;
	paint();
});

function show({ status, problem }) {
	if (status === null) {
		// No protocol for this game, or not for this person: the row takes no room.
		row.hidden = true;
		panel.request('resize', { height: 0 }).catch(() => {});
		return false;
	}
	row.hidden = false;
	count_.textContent = status ? count(status) : '';
	count_.setAttribute('aria-label', status ? `${status.online} of ${status.max} players` : '');
	map.textContent = status?.map ?? '';
	toggle.hidden = !status?.players?.length;
	names.replaceChildren(...nameItems(status?.players ?? []));
	note.textContent = problem ? `Players: ${problem}` : '';
	paint();
}

panel.ready(() => {
	fitHeight(row, 160);
	watch(show);
});
