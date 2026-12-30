import { createContext } from 'svelte';

/** Swaps the main shell and its page for the not-found page. */
export const [getNotFound, setNotFound] = createContext<() => void>();
