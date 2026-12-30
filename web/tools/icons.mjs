// Draws the PNG icons and the link preview image in static/ from favicon.svg and the app's fonts.
// Run it after changing either: node tools/icons.mjs
// BROWSER_CHANNEL=msedge or chrome uses an installed browser in place of Playwright's.
import { readFileSync, writeFileSync } from 'node:fs';
import { chromium } from '@playwright/test';

const file = (path) => new URL(`../${path}`, import.meta.url);
const icon = readFileSync(file('static/favicon.svg'), 'utf8');
const tokens = readFileSync(file('src/lib/styles/tokens.css'), 'utf8');
const font = (name) => {
	const path = `node_modules/@fontsource-variable/${name}/files/${name}-latin-wght-normal.woff2`;
	return `@font-face { font-family: '${name}'; font-weight: 100 900;
		src: url(data:font/woff2;base64,${readFileSync(file(path)).toString('base64')}); }`;
};

const browser = await chromium.launch({ channel: process.env.BROWSER_CHANNEL });

async function draw(width, height, html) {
	const page = await browser.newPage({ viewport: { width, height } });
	await page.setContent(`<style>${tokens} * { margin: 0; box-sizing: border-box; }</style>${html}`);
	await page.evaluate(() => document.fonts.ready);
	const image = await page.screenshot({ omitBackground: true });
	await page.close();
	return image;
}

const square = (size) =>
	draw(size, size, `<style>svg { display: block; width: ${size}px; }</style>${icon}`);

// One 32-pixel PNG in an ICO, for whatever asks for /favicon.ico without reading the page.
const small = await square(32);
const header = Buffer.alloc(22);
header.writeUInt16LE(1, 2);
header.writeUInt16LE(1, 4);
header.writeUInt8(32, 6);
header.writeUInt8(32, 7);
header.writeUInt16LE(1, 10);
header.writeUInt16LE(32, 12);
header.writeUInt32LE(small.length, 14);
header.writeUInt32LE(header.length, 18);
writeFileSync(file('static/favicon.ico'), Buffer.concat([header, small]));

// iOS rounds the corners itself and turns transparent ones black.
writeFileSync(
	file('static/apple-touch-icon.png'),
	await draw(
		180,
		180,
		`<style>
			body { background: var(--raised); display: grid; place-items: center; height: 180px; }
			svg { width: 132px; }
		</style>${icon}`
	)
);

writeFileSync(
	file('static/preview.png'),
	await draw(
		1200,
		630,
		`<style>
			${font('geist')} ${font('geist-mono')}
			body { width: 1200px; height: 630px; padding: 0 96px; display: flex; align-items: center;
				gap: 64px; background: var(--background); color: var(--text); font-family: geist; }
			.tile { width: 264px; height: 264px; flex: none; border: 4px solid var(--accent);
				border-radius: 32px; background: linear-gradient(var(--selected), var(--surface));
				display: flex; flex-direction: column; align-items: center; justify-content: center;
				font-family: geist-mono; line-height: 1; }
			.tile span { font-size: 36px; color: var(--text-secondary); margin-bottom: 12px; }
			.tile b { font-size: 112px; font-weight: 600; }
			h1 { font-size: 104px; font-weight: 600; letter-spacing: -0.03em; line-height: 1.1; }
			p { font-size: 38px; line-height: 1.35; color: var(--text-secondary); margin-top: 16px; }
		</style>
		<div class="tile"><span>26</span><b>Fe</b></div>
		<div><h1>Kurogane</h1><p>Game server panel</p></div>`
	)
);

await browser.close();
