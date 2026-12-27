<script lang="ts">
	import { page } from '$app/state';
	import ErrorPage from '#lib/features/shell/error-page.svelte';
</script>

<ErrorPage status={page.status} />
