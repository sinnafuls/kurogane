// `vite dev` with /api pointed at the panel under test instead of the developer's own.
import fs from 'node:fs';
import { syncBuiltinESMExports } from 'node:module';
import path from 'node:path';
import { createServer } from 'vite';

// SvelteKit looks in static/ on disk before every request, and blocks while it does. There is no
// static/ here, and on a slow mount (WSL's /mnt) those lookups took most of the server's time.
const assets = path.resolve('static') + path.sep;
if (!fs.existsSync(assets)) {
	const { existsSync } = fs;
	fs.existsSync = (file) => !String(file).startsWith(assets) && existsSync(file);
	syncBuiltinESMExports();
}

const [port, panel] = process.argv.slice(2);
const server = await createServer({
	server: {
		host: '127.0.0.1',
		port: Number(port),
		strictPort: true,
		proxy: { '/api': { target: panel } }
	}
});
await server.listen();
