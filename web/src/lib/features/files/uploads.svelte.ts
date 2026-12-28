// The upload queue: a few files at once, never replacing one without being told to.
import type { FilesApi, Upload } from '#lib/api/files.js';
import type { Failure } from '#lib/api/panel.js';
import { join } from './paths.js';

const AT_ONCE = 3;
/** How often a transfer that was refused for having too many open is tried again. */
const TRIES = 5;
const WAIT_MS = 3000;

export interface UploadItem {
	id: number;
	name: string;
	path: string;
	size: number;
	sent: number;
	status: 'queued' | 'sending' | 'exists' | 'done' | 'failed';
	message: string;
}

interface Task {
	file: Blob;
	replace: boolean;
	tries: number;
	upload?: Upload;
}

export class Uploads {
	items = $state<UploadItem[]>([]);
	readonly busy = $derived(
		this.items.some((item) => ['queued', 'sending', 'exists'].includes(item.status))
	);
	readonly conflicts = $derived(this.items.filter((item) => item.status === 'exists'));

	readonly #tasks = new Map<number, Task>();
	readonly #timers = new Set<ReturnType<typeof setTimeout>>();
	#next = 0;

	constructor(
		private api: FilesApi,
		private onDone: () => void,
		private onFailure: (failure: Failure) => void
	) {}

	add(folder: string, files: File[]): void {
		for (const file of files) {
			const id = ++this.#next;
			this.#tasks.set(id, { file, replace: false, tries: 0 });
			this.items.push({
				id,
				name: file.name,
				path: join(folder, file.name),
				size: file.size,
				sent: 0,
				status: 'queued',
				message: ''
			});
		}
		this.#pump();
	}

	replace(id: number): void {
		const item = this.items.find((entry) => entry.id === id);
		const task = this.#tasks.get(id);
		if (!item || !task) return;
		task.replace = true;
		item.status = 'queued';
		this.#pump();
	}

	/** Takes an item off the list, stopping it first. */
	remove(id: number): void {
		const task = this.#tasks.get(id);
		this.#tasks.delete(id);
		this.items = this.items.filter((entry) => entry.id !== id);
		task?.upload?.cancel();
		this.#pump();
	}

	stop(): void {
		this.#timers.forEach(clearTimeout);
		const tasks = [...this.#tasks.values()];
		this.#tasks.clear();
		this.items = [];
		for (const task of tasks) task.upload?.cancel();
	}

	#pump(): void {
		let sending = this.items.filter((item) => item.status === 'sending').length;
		for (const item of this.items) {
			if (sending >= AT_ONCE) return;
			if (item.status !== 'queued' || item.message) continue;
			sending += 1;
			void this.#send(item);
		}
	}

	async #send(item: UploadItem): Promise<void> {
		const task = this.#tasks.get(item.id)!;
		item.status = 'sending';
		item.sent = 0;
		task.upload = this.api.upload(item.path, task.file, task.replace, (sent) => (item.sent = sent));
		const result = await task.upload.done;
		// Cancelled meanwhile.
		if (!this.#tasks.has(item.id)) return;
		if (result.ok) {
			item.status = 'done';
			item.sent = item.size;
			this.onDone();
		} else if (result.code === 'file_exists') {
			item.status = 'exists';
		} else if (result.code === 'rate_limited' && ++task.tries < TRIES) {
			item.status = 'queued';
			item.message = 'Waiting for other transfers to finish';
			const timer = setTimeout(() => {
				this.#timers.delete(timer);
				item.message = '';
				this.#pump();
			}, WAIT_MS);
			this.#timers.add(timer);
		} else {
			this.#fail(item, result);
		}
		this.#pump();
	}

	#fail(item: UploadItem, failure: Failure): void {
		item.status = 'failed';
		item.message =
			failure.code === 'rate_limited'
				? 'Too many transfers are open. Try again when others have finished.'
				: failure.message;
		if (failure.code === 'disk_full') {
			// The others would run into the same limit.
			for (const other of this.items) {
				if (other.status !== 'queued') continue;
				other.status = 'failed';
				other.message = 'Not sent: the disk limit was reached.';
			}
		}
		this.onFailure(failure);
	}
}
