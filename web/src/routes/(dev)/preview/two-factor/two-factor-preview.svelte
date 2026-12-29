<!--
	Setting two-factor up before anything else, for someone the rules require it of. It is not
	drawn. Loaded only under `vite dev`. The password `wrong` and the code `000000` are refused.
-->
<script lang="ts">
	import { toast } from 'svelte-sonner';
	import AuthLayout from '#lib/features/sign-in/auth-layout.svelte';
	import SetupPage from '#lib/features/two-factor/setup-page.svelte';
	import PreviewStates from '../account/preview-states.svelte';
	import { sampleSetup, sin } from '../account/sample.js';

	const api = sampleSetup();
</script>

<svelte:head>
	<title>Set up two-factor · Kurogane</title>
</svelte:head>

<AuthLayout>
	<SetupPage
		{api}
		username={sin.username}
		onDone={() => void toast('Done. The app would open now.')}
		onSignOut={() => void toast('Signing out is not part of this preview.')}
	/>
</AuthLayout>
<PreviewStates variants={[{ state: null, label: 'Required' }]} class="px-6 pb-4" />
