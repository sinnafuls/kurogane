import { readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import type { Plugin } from 'vite';

/** Packages that reach the build through app.css, which the module list does not show. */
const fromStyles = [
	'@fontsource-variable/geist',
	'@fontsource-variable/geist-mono',
	'shadcn-svelte',
	'tailwindcss',
	'tw-animate-css'
];

const modules = fileURLToPath(new URL('../node_modules/', import.meta.url));

interface Package {
	name: string;
	version: string;
	license?: string;
	directory: string;
}

function readPackage(directory: string): Package {
	const { name, version, license } = JSON.parse(
		readFileSync(path.join(directory, 'package.json'), 'utf8')
	);
	return { name, version, license, directory };
}

/** The directory of the installed package a module belongs to. */
function packageDirectory(module: string): string | undefined {
	const file = module.split('?')[0].replaceAll('\\', '/');
	return /^(.*\/node_modules\/(?:@[^/]+\/)?[^/]+)\//.exec(file)?.[1];
}

function licenceText({ name, directory }: Package): string {
	const files = readdirSync(directory).filter((file) =>
		/^(licen[cs]e|copying|notice)([.-]|$)/i.test(file)
	);
	if (files.length === 0) throw new Error(`${name} is bundled but has no licence file`);
	return files.map((file) => readFileSync(path.join(directory, file), 'utf8').trim()).join('\n\n');
}

/** Writes licenses.txt: the licence of every package whose code or fonts are in the build. */
export function licenses(): Plugin {
	return {
		name: 'kurogane:licenses',
		apply: 'build',
		applyToEnvironment: (environment) => environment.name === 'client',
		generateBundle(_, bundle) {
			const directories = new Set(fromStyles.map((name) => path.join(modules, name)));
			for (const chunk of Object.values(bundle)) {
				if (chunk.type !== 'chunk') continue;
				for (const module of chunk.moduleIds) {
					const directory = packageDirectory(module);
					if (directory) directories.add(directory);
				}
			}
			const packages = new Map(
				[...directories].map(readPackage).map((found) => [`${found.name} ${found.version}`, found])
			);
			const sections = [...packages]
				.sort(([a], [b]) => a.localeCompare(b, 'en'))
				.map(
					([title, found]) =>
						`${title}${found.license ? ` (${found.license})` : ''}\n\n${licenceText(found)}`
				);
			const rule = `\n\n${'-'.repeat(80)}\n\n`;
			this.emitFile({
				type: 'asset',
				fileName: 'licenses.txt',
				source: `The Kurogane web app includes these packages.${rule}${sections.join(rule)}\n`
			});
		}
	};
}
