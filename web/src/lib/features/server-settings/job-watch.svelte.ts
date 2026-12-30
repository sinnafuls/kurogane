// The newest job of a server, which the console socket tells about: also the one under way when
// the page is opened. Of an import the socket says nothing more, so that one is asked for.
import { consoleSocketUrl, getServer, request, type Job } from '#lib/api/panel.js';
import { ConsoleSocket } from '#lib/features/console/console-socket.js';
import type { Connection } from '#lib/features/console/types.js';
import { pollWhileVisible } from '#lib/poll.js';

export const under = (job: Job) => job.status === 'pending' || job.status === 'running';

export class JobWatch {
	job = $state.raw<Job>();
	connection = $state<Connection>('connecting');

	constructor(
		private serverId: string,
		/** Told when a job that was under way is over, and when the socket is closed for good. */
		private onChanged: () => void
	) {}

	heard(next: Job): void {
		const ended = this.job?.id === next.id && under(this.job) && !under(next);
		this.job = next;
		if (ended) this.onChanged();
	}

	/** A job this page has just started. The socket may have said more of it already. */
	started(job: Job): void {
		if (this.job?.id !== job.id) this.job = job;
	}

	async #ask(signal: AbortSignal): Promise<void> {
		const job = this.job;
		if (job?.kind !== 'import' || !under(job)) return;
		const result = await request<Job>('GET', `/jobs/${encodeURIComponent(job.id)}`, { signal });
		if (result.ok && this.job?.id === job.id) this.heard(result.data);
	}

	/** Returns what stops it. */
	start(): () => void {
		const socket = new ConsoleSocket(() => consoleSocketUrl(this.serverId), {
			job: (job) => this.heard(job),
			connection: (state) => (this.connection = state),
			entries: () => {},
			state: () => {},
			stats: () => {},
			refused: () => {},
			unopened: async () => {
				const result = await getServer(this.serverId);
				return result.ok || !['unauthenticated', 'forbidden', 'not_found'].includes(result.code);
			},
			// The server is asked for again, which says why.
			ended: () => this.onChanged()
		});
		socket.start();
		const poller = pollWhileVisible((signal) => this.#ask(signal), 2000);
		return () => {
			socket.stop();
			poller.stop();
		};
	}
}
