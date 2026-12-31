import type { Change, ChangeStatus } from '#lib/api/changes.js';
import type { Tone } from '#lib/components/app/pill.svelte';

export const statusWords: Record<ChangeStatus, { label: string; tone: Tone }> = {
	preparing: { label: 'Preparing', tone: 'warning' },
	waiting_for_files: { label: 'Waiting for files', tone: 'warning' },
	stopping: { label: 'Stopping', tone: 'warning' },
	backing_up: { label: 'Backing up', tone: 'warning' },
	installing: { label: 'Installing', tone: 'warning' },
	starting: { label: 'Starting', tone: 'warning' },
	succeeded: { label: 'Done', tone: 'running' },
	failed: { label: 'Failed', tone: 'danger' },
	rolling_back: { label: 'Rolling back', tone: 'warning' },
	rolled_back: { label: 'Rolled back', tone: 'neutral' }
};

/** A wipe and a deploy install nothing: that step of each does something else to the files. */
export function wordsFor(kind: Change['kind'], status: ChangeStatus) {
	const words = statusWords[status];
	if (status !== 'installing') return words;
	if (kind === 'wipe') return { tone: words.tone, label: 'Removing files' };
	if (kind === 'deploy') return { tone: words.tone, label: 'Writing files' };
	return words;
}

/**
 * The steps of a change in their order. Waiting is one only for a change that waits. A deploy
 * stops the server only to restart it, and only after its files are written.
 */
export function steps(status: ChangeStatus, kind?: Change['kind']): ChangeStatus[] {
	if (kind === 'deploy') return ['preparing', 'backing_up', 'installing', 'starting'];
	const waits: ChangeStatus[] = status === 'waiting_for_files' ? ['waiting_for_files'] : [];
	return ['preparing', ...waits, 'stopping', 'backing_up', 'installing', 'starting'];
}

/** Whether no file has been changed yet, so it can still be cancelled. */
export const cancellable = (status: ChangeStatus) =>
	['preparing', 'waiting_for_files', 'stopping', 'backing_up'].includes(status);

const WEEK_MS = 7 * 24 * 60 * 60 * 1000;

/** When a finished change can no longer be rolled back. */
export const rollBackEnds = (finishedAt: string) => Date.parse(finishedAt) + WEEK_MS;
