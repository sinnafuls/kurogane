<!-- Where a password reset link leads: `/reset-password#<token>`. -->
<script lang="ts">
	import { resolve } from '$app/paths';
	import { linksApi } from '#lib/api/accounts.js';
	import ResetPage from '#lib/features/links/reset-page.svelte';
	import AuthLayout from '#lib/features/sign-in/auth-layout.svelte';
</script>

<svelte:head>
	<title>New password · Kurogane</title>
</svelte:head>

<AuthLayout>
	<ResetPage api={linksApi} signInHref={resolve('/sign-in')} />
</AuthLayout>
