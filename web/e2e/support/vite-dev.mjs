// `vite dev` with /api pointed at the panel under test instead of the developer's own.
import { createServer } from 'vite';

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
