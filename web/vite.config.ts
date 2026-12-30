import adapter from '@sveltejs/adapter-static';
import { sveltekit } from '@sveltejs/kit/vite';
import tailwindcss from '@tailwindcss/vite';
import { defineConfig } from 'vite';
import { licenses } from './tools/licenses.ts';

export default defineConfig({
	server: {
		proxy: {
			'/api': { target: 'http://127.0.0.1:8080', ws: true },
			'/extension-files': { target: 'http://127.0.0.1:8080' }
		}
	},
	plugins: [
		tailwindcss(),
		licenses(),
		sveltekit({
			compilerOptions: {
				runes: ({ filename }) =>
					filename.split(/[/\\]/).includes('node_modules') ? undefined : true
			},
			// A single-page app: the panel binary serves this shell for every page URL.
			adapter: adapter({ pages: 'build', assets: 'build', fallback: '200.html' })
		})
	]
});
