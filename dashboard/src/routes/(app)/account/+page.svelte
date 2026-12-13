<script lang="ts">
	/** Account: the NeoWorks account the node is linked to, and what it keeps in the mesh. */
	import { onMount } from 'svelte';

	import { resolve } from '$app/paths';
	import { getAccountSync, type AccountSync } from '#lib/api.ts';
	import FilesCard from '#lib/account/FilesCard.svelte';
	import { describeFailure } from '#lib/failure.ts';
	import { formatDateTime } from '#lib/format.ts';

	let sync = $state<AccountSync | null>(null);
	let loadError = $state<string | null>(null);

	onMount(async () => {
		try {
			sync = await getAccountSync();
		} catch (caught) {
			loadError = describeFailure(caught).message;
		}
	});
</script>

<svelte:head>
	<title>Account · Node dashboard</title>
</svelte:head>

<div class="page">
	<div class="page-header">
		<h1>Account</h1>
		<p class="muted">The NeoWorks account your node is linked to, and what it keeps in the mesh.</p>
	</div>

	{#if loadError !== null}
		<p class="notice error" role="alert">{loadError}</p>
	{:else if sync === null}
		<p class="muted">Loading…</p>
	{:else if !sync.linked}
		<section class="card" aria-labelledby="not-linked-heading">
			<h2 id="not-linked-heading">No account is linked</h2>
			<p>
				This node is not linked to a NeoWorks account, so there is nothing to show here yet, and
				what it earns has no account to go to.
			</p>
			<div>
				<a class="button" href={resolve('/(app)/onboarding')}>Link an account in Onboarding</a>
			</div>
		</section>
	{:else}
		<section class="card" aria-labelledby="linked-heading">
			<h2 id="linked-heading">Linked account</h2>
			<p class="email">{sync.email ?? 'Linked, but the node does not know its email.'}</p>
			<p class="muted small">
				The node reads this account's index every 15 minutes and shows what it found. It only
				reads: it never saves, renews or spends anything for the account.
			</p>
		</section>

		{#if sync.error !== null}
			<p class="notice error" role="alert">
				The node could not read the account the last time it tried: {sync.error}
				{#if sync.files !== null && sync.read_at !== null}
					The numbers below are from the last read that worked, on {formatDateTime(sync.read_at)}.
				{/if}
			</p>
		{/if}

		{#if sync.files !== null}
			<FilesCard files={sync.files} readAt={sync.read_at} />
		{:else if sync.error === null}
			<p class="notice" role="status">
				The node has not read the account yet. It reads straight after an account is linked and
				then every 15 minutes, so reload this page in a moment.
			</p>
		{/if}
	{/if}
</div>

<style>
	.email {
		font-size: 1.2rem;
		font-weight: 600;
		overflow-wrap: anywhere;
	}
</style>
