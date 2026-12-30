<!-- What the panel is connected to. Each thing is a section of its own. -->
<script lang="ts">
	import { pageTitle } from '#lib/branding.svelte.js';
	import { watching } from '#lib/api/accounts.js';
	import { dnsCredentialsApi, sharedDomainsApi } from '#lib/api/domains.js';
	import type { Failure } from '#lib/api/panel.js';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import DnsTokens from '#lib/features/domains/dns-tokens.svelte';
	import ModSettings from '#lib/features/integrations/mod-settings.svelte';
	import SharedDomains from '#lib/features/domains/shared-domains.svelte';
	import NotFound from '#lib/features/shell/not-found.svelte';
	import { getSession } from '#lib/features/shell/session.js';

	const session = getSession();

	// Someone who is not an admin is not told that this page exists, and nothing is asked for.
	let missing = $state(!session.user.is_admin);

	const failed = (failure: Failure) => {
		if (failure.code === 'unauthenticated') session.ended();
	};

	/** The panel answers a list with `not_found` to someone who is no longer an admin. */
	function guarded<T extends { list: (signal?: AbortSignal) => Promise<{ ok: true } | Failure> }>(
		calls: T
	): T {
		const watched = watching(calls, failed);
		return {
			...watched,
			list: async (signal?: AbortSignal) => {
				const result = await watched.list(signal);
				if (!result.ok && result.code === 'not_found') missing = true;
				return result;
			}
		};
	}

	const credentials = guarded(dnsCredentialsApi('admin'));
	const shared = guarded(sharedDomainsApi);
</script>

<svelte:head>
	<!-- The not-found page brings its own title. -->
	{#if !missing}
		<title>{pageTitle('Integrations')}</title>
	{/if}
</svelte:head>

{#if missing}
	<NotFound />
{:else}
	<div class="mx-auto flex w-full max-w-[1036px] flex-col gap-6">
		<PageHeader title="Integrations" description="Services that the panel is connected to." />
		<ModSettings onFailure={failed} />
		<DnsTokens
			api={credentials}
			title="Cloudflare tokens"
			description="The panel’s own tokens, for the domains it shares."
		/>
		<SharedDomains api={shared} {credentials} />
	</div>
{/if}
