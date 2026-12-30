<!-- Where a link that confirms an email address leads: `/confirm-email#<token>`. -->
<script lang="ts">
	import { resolve } from '$app/paths';
	import { linksApi } from '#lib/api/accounts.js';
	import ConfirmEmailPage from '#lib/features/links/confirm-email-page.svelte';
	import AuthLayout from '#lib/features/sign-in/auth-layout.svelte';
</script>

<svelte:head>
	<title>Confirm address · Kurogane</title>
</svelte:head>

<AuthLayout>
	<ConfirmEmailPage api={linksApi} signInHref={resolve('/sign-in')} homeHref={resolve('/(app)')} />
</AuthLayout>
