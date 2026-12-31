'use strict';

/** Asks who plays, now and every 15 seconds while the page is visible. `show` gets the status, or
 * the reason there is none; it returns false to end this. Returns what asks again at once. */
function watch(show) {
	let timer;
	let turn = 0;
	async function refresh() {
		clearTimeout(timer);
		if (document.visibilityState !== 'visible') return;
		const mine = ++turn;
		const answer = await panel.call('players').catch((error) => ({ problem: error.message }));
		// A later question is under way.
		if (mine !== turn) return;
		if (show(answer) !== false) timer = setTimeout(refresh, 15000);
	}
	document.addEventListener('visibilitychange', refresh);
	refresh();
	return refresh;
}

/** `12 / 64` */
const count = (status) => `${status.online} / ${status.max}`;

/** A name is what a stranger typed: it only ever goes in as text. */
const nameItems = (players) =>
	players.map((player) => {
		const played =
			player.seconds === null
				? null
				: element('span', { className: 'hint', textContent: duration(player.seconds) });
		return element('li', null, element('span', { textContent: player.name }), played);
	});

function duration(seconds) {
	const minutes = Math.floor(seconds / 60);
	return minutes < 60 ? `${minutes} min` : `${Math.floor(minutes / 60)} h ${minutes % 60} min`;
}

/** Why there are no names, or nothing. */
const withoutNames = (status) => {
	if (status.players === null) return 'This game does not say who is playing.';
	return status.players.length ? '' : 'Nobody is named.';
};
