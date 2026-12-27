<script lang="ts">
	import '../app.css';
	import { Toaster } from '#lib/components/ui/sonner/index.js';
	import type { LayoutProps } from './$types';

	let { children }: LayoutProps = $props();
</script>

{@render children()}

<!-- High enough to leave the console's command line free. -->
<Toaster offset={{ bottom: 92, right: 40 }} mobileOffset={{ bottom: 92, left: 16, right: 16 }} />
