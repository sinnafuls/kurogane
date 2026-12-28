/**
 * For a dialog whose action removed the button that opened it: focus goes to the list instead
 * of being lost. Use as `onCloseAutoFocus`.
 */
export function focusList(event: Event): void {
	event.preventDefault();
	document.querySelector<HTMLElement>('[data-file-list]')?.focus({ preventScroll: true });
}
