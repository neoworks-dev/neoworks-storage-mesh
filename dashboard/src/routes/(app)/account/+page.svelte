<script lang="ts">
	/** Account: the NeoWorks account the node is linked to, and what it keeps in the mesh. */
	import { List, ListItem, StatusBadge } from '@neoworks-dev/ui';
	import UserIcon from 'phosphor-svelte/lib/UserIcon';
	import { onMount } from 'svelte';

	import { resolve } from '$app/paths';
	import { getAccountSync, type AccountSync } from '#lib/api.ts';
	import FilesCard from '#lib/account/FilesCard.svelte';
	import { describeFailure } from '#lib/failure.ts';
	import Loading from '#lib/status/Loading.svelte';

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

<div class="flex flex-col gap-4">
	<h1 class="text-title">Account</h1>

	{#if loadError !== null}
		<p class="text-body-small text-danger" role="alert">{loadError}</p>
	{:else if sync === null}
		<Loading />
	{:else if !sync.linked}
		<List variant="card">
			<ListItem
				headline="Link an account"
				supportingText="No account linked"
				icon={UserIcon}
				href={resolve('/(app)/onboarding')}
				chevron
			/>
		</List>
	{:else}
		<!-- A constant, so that the snippet below knows the answer is in. -->
		{@const linked = sync}
		<List variant="card">
			<ListItem headline={linked.email ?? 'Linked account'} icon={UserIcon} lines={1}>
				{#snippet trailing()}
					{#if linked.error !== null}
						<StatusBadge tone="danger">Sync failed</StatusBadge>
					{:else if linked.files !== null}
						<StatusBadge tone="success">Synced</StatusBadge>
					{:else}
						<StatusBadge>Not read yet</StatusBadge>
					{/if}
				{/snippet}
			</ListItem>
		</List>

		{#if sync.error !== null}
			<p class="text-body-small text-danger" role="alert">Last read failed: {sync.error}</p>
		{/if}

		{#if sync.files !== null}
			<FilesCard files={sync.files} readAt={sync.read_at} />
		{/if}
	{/if}
</div>
