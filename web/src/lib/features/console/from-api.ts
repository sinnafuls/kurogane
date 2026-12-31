// Turns the panel's answers into what the server pages show.
import type { Job, Server } from '#lib/api/panel.js';
import { openChange } from '#lib/features/changes/state.svelte.js';
import { allowedPower, oneLine, problemText, shownState } from '#lib/features/servers/from-api.js';
import type { ConsoleServer } from './types.js';

/** The states the lifecycle accepts a reinstall from. */
const reinstallable = new Set<Server['status']['state']>(['install_failed', 'offline', 'crashed']);

/** The server for its header. A failed install's job says why when the server does not. */
export function consoleServer(server: Server, job?: Job): ConsoleServer {
	let problem = problemText(server.status);
	const install = job?.kind === 'install' || job?.kind === 'reinstall' ? job : undefined;
	if (!problem && server.status.state === 'install_failed' && install?.status === 'failed') {
		problem = (install.error && oneLine(install.error)) || undefined;
	}
	const may = (permission: Server['permissions'][number]) =>
		server.permissions.includes(permission);
	const changing = openChange(server.id)?.title;
	return {
		id: server.id,
		name: server.name,
		symbol: server.template.symbol,
		template: server.template.name,
		state: shownState(server.status.state, server.status.asleep),
		problem,
		address: server.domain ?? server.address,
		node: server.node.name,
		allowed: allowedPower(server),
		canWrite: server.permissions.includes('console.write'),
		canReinstall:
			may('server.reinstall') && reinstallable.has(server.status.state) && changing === undefined,
		suspended: server.suspended,
		changing,
		changes: server.template.capabilities.some((one) =>
			['minecraft-java', 'palworld', 'rust'].includes(one)
		)
			? {
					list: may('startup.read'),
					console: may('console.read'),
					manage: may('server.reinstall'),
					bring: may('mods.install')
				}
			: undefined,
		software: server.template.capabilities.includes('minecraft-java') && may('startup.read')
	};
}
