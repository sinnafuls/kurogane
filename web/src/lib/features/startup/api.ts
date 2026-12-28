// What the Startup page asks of the panel for one server, so that the development preview
// can answer with samples instead.
import {
	getStartup,
	getTemplate,
	updateStartup,
	upgradeServer,
	type Result,
	type Startup,
	type TemplateDetails,
	type UpdateStartup,
	type UpgradeServer
} from '#lib/api/panel.js';

export interface StartupApi {
	get(signal?: AbortSignal): Promise<Result<Startup>>;
	update(body: UpdateStartup): Promise<Result<Startup>>;
	/** For admins. */
	upgrade(body: UpgradeServer): Promise<Result<Startup>>;
	/** One version of a template, to show what an upgrade changes. For admins. */
	template(id: string, signal?: AbortSignal): Promise<Result<TemplateDetails>>;
}

export function startupApi(serverId: string): StartupApi {
	return {
		get: (signal) => getStartup(serverId, signal),
		update: (body) => updateStartup(serverId, body),
		upgrade: (body) => upgradeServer(serverId, body),
		template: getTemplate
	};
}
