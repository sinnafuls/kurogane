import type { Template, TemplateGroup } from '#lib/api/panel.js';

export interface Section {
	/** The group's ID, or nothing for the templates in no group. */
	id: string;
	/** Nothing for the templates in no group. */
	name: string;
	templates: Template[];
}

/**
 * The templates by group, the groups in their order and those in none last. Groups with no
 * template here are left out. A template whose group is not among `groups` counts as in none.
 */
export function sections(templates: Template[], groups: TemplateGroup[]): Section[] {
	const known = new Map<string, Section>(
		groups.map((group) => [group.id, { id: group.id, name: group.name, templates: [] }])
	);
	const rest: Section = { id: '', name: '', templates: [] };
	for (const template of templates) {
		(known.get(template.group_id ?? '') ?? rest).templates.push(template);
	}
	return [...known.values(), rest].filter((section) => section.templates.length > 0);
}
