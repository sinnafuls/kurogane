import { createContext } from 'svelte';

/** The command palette, for the pages inside the signed-in layout. */
export interface Search {
	/** Opens the palette. Nothing happens while another dialog is open. */
	open: () => void;
}

export const [getSearch, setSearch] = createContext<Search>();
