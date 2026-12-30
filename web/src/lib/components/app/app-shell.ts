import type { Component, Snippet } from 'svelte';

export interface NavItem {
	label: string;
	href: string;
	icon: Component;
	current?: boolean;
}

export interface NavGroup {
	label?: string;
	items: NavItem[];
}

export interface Breadcrumb {
	label: string;
	href?: string;
}

export interface AppShellProps {
	user: { username: string; is_admin: boolean; avatar?: string | null };
	/** Names the navigation landmark, such as "Main" or "Server". */
	navLabel: string;
	nav: NavGroup[];
	/** A link above the groups, such as "All servers". */
	back?: { label: string; href: string };
	breadcrumbs: Breadcrumb[];
	onSignOut: () => void | Promise<void>;
	/** The user menu links to the account page only when this is given. */
	accountHref?: string;
	/** The search box is shown only when this is given. */
	onSearch?: () => void;
	/** A 1240 px column with padding (default), or the full width without padding. */
	width?: 'content' | 'full';
	/** Replaces the phone top bar, as on the phone console. */
	mobileHeader?: Snippet;
	children: Snippet;
}

export type Props = AppShellProps;
