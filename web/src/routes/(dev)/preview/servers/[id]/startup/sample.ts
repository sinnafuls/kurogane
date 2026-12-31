// A sample of one server's startup settings. Loaded only under `vite dev`.
import {
	failure,
	type Failure,
	type Result,
	type Startup,
	type StartupVariable,
	type Template,
	type TemplateVariable
} from '#lib/api/panel.js';
import type { StartupApi } from '#lib/features/startup/api.js';

const text = (min: number, max: number) => ({ type: 'string' as const, min, max, pattern: null });

function variable(
	key: string,
	label: string,
	description: string,
	value: string,
	rules: TemplateVariable['rules'],
	more: Partial<StartupVariable> = {}
): StartupVariable {
	return {
		key,
		label,
		description,
		default: value,
		value,
		editable: true,
		hidden: false,
		optional: false,
		rules,
		...more
	};
}

const images = [
	{ label: 'Java 17', image: 'ghcr.io/pterodactyl/yolks:java_17' },
	{ label: 'Java 21', image: 'ghcr.io/pterodactyl/yolks:java_21' },
	{ label: 'Java 25', image: 'ghcr.io/pterodactyl/yolks:java_25' }
];

const variables: StartupVariable[] = [
	variable('SERVER_JARFILE', 'Server jar', 'The file started by the command above.', 'paper.jar', {
		...text(1, 64)
	}),
	variable(
		'MINECRAFT_VERSION',
		'Minecraft version',
		'Used when the server is reinstalled.',
		'1.21.8',
		text(1, 32)
	),
	variable(
		'BUILD_NUMBER',
		'Paper build',
		'Leave as latest to get the newest build.',
		'latest',
		text(1, 16)
	),
	variable('DIFFICULTY', 'Difficulty', 'Applies to new worlds.', 'normal', {
		type: 'choice',
		options: ['peaceful', 'easy', 'normal', 'hard']
	}),
	variable('VIEW_DISTANCE', 'View distance', 'In chunks, from 2 to 32.', '10', {
		type: 'integer',
		min: 2,
		max: 32
	}),
	variable('ONLINE_MODE', 'Check accounts', 'Players must own the game.', 'true', {
		type: 'boolean',
		digits: false,
		must_be_true: false
	}),
	variable(
		'EULA',
		'I accept the Minecraft EULA',
		'Read it at https://aka.ms/MinecraftEULA. The server does not start without it.',
		'true',
		{ type: 'boolean', digits: false, must_be_true: true }
	),
	variable(
		'JVM_FLAGS',
		'Extra JVM flags',
		'Added to the command as they are.',
		'-XX:+UseG1GC',
		text(0, 256),
		{ editable: false, optional: true }
	),
	variable(
		'DOWNLOAD_TOKEN',
		'Download token',
		'Sent to the build server by the install script.',
		'kg-4f1a9c',
		text(0, 64),
		{ editable: false, hidden: true, optional: true }
	)
];

const defaultCommand =
	'java -Xms128M -XX:MaxRAMPercentage=75.0 {{JVM_FLAGS}} -jar {{SERVER_JARFILE}} --nogui';

export const startup: Startup = {
	command: defaultCommand,
	default_command: defaultCommand,
	image: images[1].image,
	images,
	latest_template_id: null,
	template_id: 'minecraft-paper-v3',
	template_version: 3,
	variables
};

/** The next version of the template: one setting more, one gone, one rule tighter, terms anew. */
const nextTemplate: Template = {
	id: 'minecraft-paper-v4',
	slug: 'minecraft-paper',
	name: 'Minecraft (Paper)',
	symbol: 'Mc',
	source: 'native',
	version: 4,
	servers: 6,
	outdated_servers: 2,
	capabilities: ['minecraft-java', 'plugins'],
	group_id: null,
	description: '',
	images: images.slice(1),
	install_root: false,
	variables: [
		...variables
			.filter((item) => item.key !== 'BUILD_NUMBER')
			.map(({ value: _value, ...rest }): TemplateVariable => {
				void _value;
				return rest.key === 'VIEW_DISTANCE'
					? {
							...rest,
							description: 'In chunks, from 12 to 32.',
							rules: { type: 'integer', min: 12, max: 32 }
						}
					: rest;
			}),
		{
			key: 'SIMULATION_DISTANCE',
			label: 'Simulation distance',
			description: 'How far from a player the world keeps running, in chunks.',
			default: '8',
			editable: true,
			hidden: false,
			optional: false,
			rules: { type: 'integer', min: 2, max: 32 }
		},
		{
			key: 'TELEMETRY',
			label: 'I accept that Paper reports anonymous usage',
			description: 'Paper sends the number of players and the plugins in use.',
			default: 'false',
			editable: true,
			hidden: false,
			optional: false,
			rules: { type: 'boolean', digits: false, must_be_true: true }
		}
	]
};

const many: StartupVariable[] = Array.from({ length: 28 }, (_, index) =>
	variable(
		`GAMERULE_${String(index + 1).padStart(2, '0')}`,
		`Game rule ${index + 1}`,
		index % 3 === 0 ? 'Written to the config file when the server starts.' : '',
		index % 4 === 0 ? 'true' : String(index * 5),
		index % 4 === 0
			? { type: 'boolean', digits: false, must_be_true: false }
			: { type: 'integer', min: 0, max: 1000 }
	)
);

const hostile: StartupVariable[] = [
	variable(
		'SERVER_JARFILE',
		'Server\u202ejar <img src=x onerror=alert(1)>',
		'A-description-without-any-spaces-that-is-far-longer-than-the-column-it-has-to-fit-in-and-so-has-to-wrap-somewhere. See https://example.com/\u202egnp.exe for more.',
		'paper.jar',
		text(1, 64)
	),
	variable('MODE', 'Mode', '', '<b>bold</b>', {
		type: 'choice',
		options: ['<b>bold</b>', 'plain\u202e', 'an-option-with-a-very-long-name-that-does-not-fit']
	})
];

const WAIT_MS = 400;
const wait = () => new Promise((done) => setTimeout(done, WAIT_MS));
const never = <T>() => new Promise<T>(() => {});
const ok = <T>(data: T): Result<T> => ({ ok: true, data });

function refused(field: string, message: string): Failure {
	const answer = failure(422, 'validation_failed');
	answer.fields[field] = message;
	return answer;
}

/** A panel made of the sample. `state` names what is different or goes wrong. */
export function sampleStartup(state: string | null, admin: boolean): StartupApi {
	let current: Startup = startup;
	if (state === 'upgrade') current = { ...startup, latest_template_id: nextTemplate.id };
	else if (state === 'many') current = { ...startup, variables: [...variables, ...many] };
	else if (state === 'hostile') {
		current = {
			...startup,
			variables: hostile,
			command: 'java -jar {{SERVER_JARFILE}} \u202e--nogui; <script>alert(1)</script>',
			images: [
				...images,
				{ label: 'Java 8', image: 'ghcr.io/pterodactyl/yolks:java_8' },
				{
					label: 'Graal\u202e 21',
					image: 'ghcr.io/example/an-image-with-a-very-long-name:graalvm_21'
				}
			]
		};
	} else if (state === 'own-command') {
		current = {
			...startup,
			command:
				'java -Xms1G -Xmx{{SERVER_MEMORY}}M -jar {{SERVER_JARFILE}} --nogui --world-dir worlds'
		};
	} else if (state === 'one-image') current = { ...startup, images: images.slice(1, 2) };

	// Hidden variables are left out for everyone but admins.
	const seen = (value: Startup): Startup =>
		admin ? value : { ...value, variables: value.variables.filter((item) => !item.hidden) };

	return {
		async get() {
			if (state === 'loading') return never();
			await wait();
			if (state === 'error') return failure(0, 'unreachable');
			return ok(seen(current));
		},
		async update(body) {
			await wait();
			if (state === 'conflict') {
				return failure(
					409,
					'conflict',
					'The server is being reinstalled. Try again when it has finished.'
				);
			}
			if (state === 'refused') {
				const key = Object.keys(body.variables ?? {})[0] ?? 'SERVER_JARFILE';
				return refused(`variables.${key}`, 'The panel does not allow that value.');
			}
			if (body.command && body.command.includes('{{NOPE}}')) {
				return refused('command', '{{NOPE}} is not a variable');
			}
			current = {
				...current,
				image: body.image ?? current.image,
				command:
					body.command === null ? current.default_command : (body.command ?? current.command),
				variables: current.variables.map((item) => ({
					...item,
					value: body.variables?.[item.key] ?? item.value
				}))
			};
			return ok(seen(current));
		},
		async upgrade(body) {
			await wait();
			const had = new Map(current.variables.map((item) => [item.key, item.value]));
			current = {
				...current,
				template_id: nextTemplate.id,
				template_version: nextTemplate.version,
				latest_template_id: null,
				images: nextTemplate.images,
				variables: nextTemplate.variables.map((item) => ({
					...item,
					value: body.variables?.[item.key] ?? had.get(item.key) ?? item.default
				}))
			};
			return ok(seen(current));
		},
		async template() {
			await wait();
			return ok({ template: nextTemplate, yaml: '' });
		}
	};
}
