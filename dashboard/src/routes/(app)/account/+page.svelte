<script lang="ts">
	/** Account: the NeoWorks account the node is linked to, and what it keeps in the mesh. */
	import { Card, IconCircle, ListRow, StatusBadge } from '@neoworks-dev/ui';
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
	<h1 class="text-xl font-semibold text-default">Account</h1>

	{#if loadError !== null}
		<p class="text-sm text-red" role="alert">{loadError}</p>
	{:else if sync === null}
		<Loading />
	{:else if !sync.linked}
		<ListRow
			title="Link an account"
			subtitle="No account linked"
			href={resolve('/(app)/onboarding')}
			chevron
		>
			{#snippet leading()}
				<IconCircle icon={UserIcon} tone="amber" size="sm" />
			{/snippet}
		</ListRow>
	{:else}
		<Card surface="elevated">
			<div class="flex items-center gap-3">
				<IconCircle icon={UserIcon} size="sm" />
				<p class="min-w-0 flex-1 truncate text-sm font-medium text-default">
					{sync.email ?? 'Linked account'}
				</p>
				{#if sync.error !== null}
					<StatusBadge tone="red">Sync failed</StatusBadge>
				{:else if sync.files !== null}
					<StatusBadge tone="green">Synced</StatusBadge>
				{:else}
					<StatusBadge>Not read yet</StatusBadge>
				{/if}
			</div>
		</Card>

		{#if sync.error !== null}
			<p class="text-sm text-red" role="alert">Last read failed: {sync.error}</p>
		{/if}

		{#if sync.files !== null}
			<FilesCard files={sync.files} readAt={sync.read_at} />
		{/if}
	{/if}
</div>
