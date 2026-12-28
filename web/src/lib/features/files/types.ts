import type { FilesApi, FileEntry } from '#lib/api/files.js';
import type { Failure, Result } from '#lib/api/panel.js';
import type { Component, Snippet } from 'svelte';

/** What the files page needs to know about the server. */
export interface FilesServer {
	name: string;
	canWrite: boolean;
	canSftp: boolean;
	/** The server's SFTP page. Without it, the details open in a dialog. */
	sftpHref?: string;
	/** Why nothing can be changed, when the person could otherwise. */
	blocked?: 'installing' | 'offline';
	running: boolean;
}

/** What the file tools add to the list. All of it is left out without them. */
export interface ListParts {
	toolbar?: Snippet;
	above?: Snippet;
	menu?: Snippet<[FileEntry]>;
	/** How much of the top of the screen is taken by what stays there. */
	stuck?: number;
	selected?: Set<string>;
	onSelect?: (selected: Set<string>) => void;
}

/** A destination folder to choose. */
export interface FolderRequest {
	title: string;
	description: string;
	/** The label of the button that uses the folder shown. */
	action: string;
	/** Where the choosing starts. */
	start: string;
	/** Folders that can neither be entered nor chosen, because they are being moved. */
	excluded: string[];
	/** A folder that would change nothing, and why. */
	unchanged?: { path: string; reason: string };
	run: (folder: string) => Promise<Result<unknown>>;
	/** True when a successful run removes the button that asked. */
	removesOpener?: boolean;
}

export interface PickerProps {
	api: FilesApi;
	request: FolderRequest | undefined;
}

export interface ToolsProps {
	api: FilesApi;
	server: FilesServer;
	/** The folder shown. */
	path: string;
	entries: FileEntry[];
	/** Lists the folder again. */
	refresh: () => void;
	/** Opens a file in the editor. */
	open: (path: string) => void;
	/** Something was renamed, moved or deleted (`to` is null). */
	moved: (from: string, to: string | null) => void;
	onFailure: (failure: Failure) => void;
	/** True while leaving the page would cut something off. */
	busy: boolean;
	children: Snippet<[ListParts]>;
}
