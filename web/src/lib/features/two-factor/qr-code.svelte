<!--
	A QR code from the rows the panel answers with, each a string of `0` and `1`. It is drawn
	dark on light whatever the theme, with the four modules of margin that scanners expect.
-->
<script lang="ts">
	const MARGIN = 4;

	let { rows, label }: { rows: string[]; label: string } = $props();

	const size = $derived((rows[0]?.length ?? 0) + MARGIN * 2);

	// One rectangle for each run of dark modules in a row.
	const modules = $derived.by(() => {
		let path = '';
		rows.forEach((row, y) => {
			for (let x = 0; x < row.length; x += 1) {
				if (row[x] !== '1') continue;
				let end = x;
				while (row[end + 1] === '1') end += 1;
				const width = end - x + 1;
				path += `M${x + MARGIN} ${y + MARGIN}h${width}v1h-${width}z`;
				x = end;
			}
		});
		return path;
	});
</script>

<svg
	viewBox="0 0 {size} {size}"
	role="img"
	aria-label={label}
	shape-rendering="crispEdges"
	class="size-44 shrink-0 rounded-md"
>
	<rect width={size} height={size} class="fill-text" />
	<path d={modules} class="fill-background" />
</svg>
