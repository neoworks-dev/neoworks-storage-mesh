<script lang="ts">
	/**
	 * Earnings: what the node earned from the coordinator, and what its space
	 * would earn at its price. The two come from separate requests and show
	 * separately, since the coordinator can fail one and not the other.
	 */
	import { Button, Card } from '@neoworks-dev/ui';
	import { onMount } from 'svelte';

	import {
		getEarnings,
		getReturns,
		type EstimatedReturns,
		type TokenEarnings
	} from '#lib/api.ts';
	import EarnedTokens from '#lib/earnings/EarnedTokens.svelte';
	import EstimatedReturnsCard from '#lib/earnings/EstimatedReturnsCard.svelte';
	import { settle, type Loaded } from '#lib/loaded.ts';
	import Loading from '#lib/status/Loading.svelte';

	let earnings = $state<Loaded<TokenEarnings>>({ kind: 'loading' });
	let returns = $state<Loaded<EstimatedReturns>>({ kind: 'loading' });

	/** Whether either answer is missing for a reason that asking again may fix. */
	let canTryAgain = $derived(
		[earnings.kind, returns.kind].some((kind) => kind === 'unavailable' || kind === 'failed')
	);

	onMount(load);

	/** Asks the node for both, and shows each as soon as its answer is in. */
	async function load() {
		earnings = { kind: 'loading' };
		returns = { kind: 'loading' };
		await Promise.all([
			settle(getEarnings()).then((loaded) => (earnings = loaded)),
			settle(getReturns()).then((loaded) => (returns = loaded))
		]);
	}
</script>

<svelte:head>
	<title>Earnings · Node dashboard</title>
</svelte:head>

<div class="flex flex-col gap-4">
	<h1 class="text-title">Earnings</h1>

	{#if earnings.kind === 'loading' || returns.kind === 'loading'}
		<Loading />
	{/if}

	{#if earnings.kind === 'ready'}
		<EarnedTokens earnings={earnings.value} />
	{:else if earnings.kind === 'unavailable'}
		<!-- The node's reason, such as having no coordinator, is a normal state. -->
		<Card variant="elevated">
			<p class="text-body-small text-muted" role="status">{earnings.message}</p>
		</Card>
	{:else if earnings.kind === 'failed'}
		<p class="text-body-small text-danger" role="alert">{earnings.message}</p>
	{/if}

	{#if returns.kind === 'ready'}
		<EstimatedReturnsCard returns={returns.value} />
	{:else if returns.kind === 'unavailable'}
		<Card variant="elevated">
			<p class="text-body-small text-muted" role="status">{returns.message}</p>
		</Card>
	{:else if returns.kind === 'failed'}
		<p class="text-body-small text-danger" role="alert">{returns.message}</p>
	{/if}

	{#if canTryAgain}
		<div>
			<Button size="sm" onclick={load}>Try again</Button>
		</div>
	{/if}
</div>
