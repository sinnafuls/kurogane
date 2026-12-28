import { tick } from 'svelte';

/**
 * For a dialog whose action removed the button that opened it: focus goes to the list instead
 * of being lost. Use as `onCloseAutoFocus`.
 */
export function focusList(event: Event): void {
	event.preventDefault();
	document.querySelector<HTMLElement>('[data-file-list]')?.focus({ preventScroll: true });
}

/**
 * For after an action that removes or disables the control that had focus: focus then moves to
 * a nearby one. Does nothing when something else has it.
 */
export async function keepFocus(target: () => HTMLElement | null | undefined): Promise<void> {
	await tick();
	const active = document.activeElement;
	if (!active || active === document.body || (active as HTMLButtonElement).disabled) {
		target()?.focus({ preventScroll: true });
	}
}

export const fileList = () => document.querySelector<HTMLElement>('[data-file-list]');
