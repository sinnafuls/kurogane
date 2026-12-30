<!-- For a page inside the main shell to say that it does not exist. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { getNotFound } from './not-found.js';

	const notFound = getNotFound();
	onMount(notFound);
</script>
