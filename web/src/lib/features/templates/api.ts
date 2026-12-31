// What the template pages ask of the panel, so that the development previews can answer
// with samples instead.
import {
	createTemplate,
	createTemplateGroup,
	deleteTemplate,
	deleteTemplateGroup,
	getTemplate,
	importEgg,
	listTemplateGroups,
	listTemplates,
	orderTemplateGroups,
	renameTemplateGroup,
	setTemplateGroup,
	updateTemplate,
	type CreateTemplate,
	type EggImport,
	type Result,
	type Template,
	type TemplateDetails,
	type TemplateGroup,
	type TemplateSource,
	type UpdateTemplate
} from '#lib/api/panel.js';
import { visibleText } from '#lib/components/app/untrusted-text.svelte';

export interface TemplatesApi {
	list(signal?: AbortSignal): Promise<Result<{ items: Template[]; more: boolean }>>;
	get(id: string, signal?: AbortSignal): Promise<Result<TemplateDetails>>;
	create(body: CreateTemplate): Promise<Result<TemplateDetails>>;
	update(id: string, body: UpdateTemplate): Promise<Result<TemplateDetails>>;
	remove(id: string): Promise<Result<void>>;
	importEgg(egg: string): Promise<Result<EggImport>>;
	groups(signal?: AbortSignal): Promise<Result<TemplateGroup[]>>;
	createGroup(name: string): Promise<Result<TemplateGroup>>;
	renameGroup(id: string, name: string): Promise<Result<TemplateGroup>>;
	orderGroups(ids: string[]): Promise<Result<void>>;
	removeGroup(id: string): Promise<Result<void>>;
	/** Puts a template in a group, or in none. */
	move(id: string, groupId: string | null): Promise<Result<void>>;
}

export const templatesApi: TemplatesApi = {
	list: listTemplates,
	get: getTemplate,
	create: createTemplate,
	update: updateTemplate,
	remove: deleteTemplate,
	importEgg,
	groups: listTemplateGroups,
	createGroup: createTemplateGroup,
	renameGroup: renameTemplateGroup,
	orderGroups: orderTemplateGroups,
	removeGroup: deleteTemplateGroup,
	move: setTemplateGroup
};

/** Where the template pages are. The previews have addresses of their own. */
export interface TemplateHrefs {
	list: string;
	edit: (id: string) => string;
	/** A new template that starts as a copy of this one. */
	copy: (id: string) => string;
}

/** The most the panel takes for an egg or a template, in bytes. */
export const MAX_BYTES = 1024 * 1024;

export const sourceLabel: Record<TemplateSource, string> = {
	native: 'Built in',
	egg: 'Imported egg',
	custom: 'Custom'
};

/** Two letters for the tile. A symbol that hides characters is not shown at all. */
export function tileSymbol(symbol: string): string {
	const shown = visibleText(symbol);
	return [...shown].length <= 2 ? shown : '··';
}

/** A file name for a template's YAML, from a name that may hold anything. */
export function yamlName(name: string): string {
	const slug = name
		.toLowerCase()
		.replace(/[^a-z0-9]+/g, '-')
		.replace(/^-+|-+$/g, '')
		.slice(0, 40);
	return `${slug || 'template'}.yaml`;
}

export function plural(count: number, one: string, many = `${one}s`): string {
	return `${count} ${count === 1 ? one : many}`;
}
