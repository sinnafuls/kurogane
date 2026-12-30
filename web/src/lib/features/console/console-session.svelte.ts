// One server's live console as a page uses it: the console page and the window it pops out into.
import { toast } from 'svelte-sonner';
import { getSession } from '#lib/features/shell/session.js';
import { downloadLog } from './download.js';
import { consoleServer } from './from-api.js';
import { LiveConsole } from './live-console.svelte.js';
import type { PowerAction } from './types.js';

/** Call while a component is set up. The component starts and stops `live` itself. */
export function consoleSession(serverId: string) {
	const session = getSession();
	const live = new LiveConsole({
		serverId,
		admin: session.user.is_admin,
		onSessionEnded: session.ended,
		onRefused: (_code, detail) =>
			toast.error(`The command was not sent. ${detail || 'The panel did not accept it.'}`)
	});

	const status = $derived(live.phase === 'missing' ? 'error' : live.phase);
	const server = $derived(
		live.phase === 'ready' && live.server ? consoleServer(live.server, live.job) : undefined
	);

	async function power(action: PowerAction) {
		const result = await live.power(action);
		if (!result || result.ok || result.code === 'unauthenticated') return;
		toast.error(`Could not ${action} ${server?.name ?? 'the server'}. ${result.message}`);
	}

	function send(command: string) {
		const outcome = live.send(command);
		if (outcome === 'invalid') {
			toast.error('A command is one line of at most 1024 characters.');
		} else if (outcome === 'offline') {
			toast.error('The command was not sent. The console is not connected.');
		}
	}

	function download() {
		if (server) downloadLog(server.name, live.entries);
	}

	return {
		live,
		get status() {
			return status;
		},
		get server() {
			return server;
		},
		power,
		send,
		download
	};
}
