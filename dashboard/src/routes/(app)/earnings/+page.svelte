<script lang="ts">
	/**
	 * Earnings: what the node earned from the coordinator, and what its space
	 * would earn at its price. The two come from separate requests and show
	 * separately, since the coordinator can fail one and not the other.
	 */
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

<div class="page">
	<div class="page-header">
		<h1>Earnings</h1>
		<p class="muted">What your node earned and what its space could earn.</p>
	</div>

	{#if earnings.kind === 'loading' || returns.kind === 'loading'}
		<p class="muted">Loading…</p>
	{/if}

	{#if earnings.kind === 'ready'}
		<EarnedTokens earnings={earnings.value} />
	{:else if earnings.kind === 'unavailable'}
		<!-- The node's reason, such as having no coordinator, is a normal state. -->
		<section class="card" aria-labelledby="earned-unavailable-heading">
			<h2 id="earned-unavailable-heading">Earned</h2>
			<p class="notice" role="status">{earnings.message}</p>
		</section>
	{:else if earnings.kind === 'failed'}
		<p class="notice error" role="alert">{earnings.message}</p>
	{/if}

	{#if returns.kind === 'ready'}
		<EstimatedReturnsCard returns={returns.value} />
	{:else if returns.kind === 'unavailable'}
		<section class="card" aria-labelledby="returns-unavailable-heading">
			<h2 id="returns-unavailable-heading">Estimated returns</h2>
			<p class="notice" role="status">{returns.message}</p>
		</section>
	{:else if returns.kind === 'failed'}
		<p class="notice error" role="alert">{returns.message}</p>
	{/if}

	{#if canTryAgain}
		<div>
			<button type="button" class="secondary" onclick={load}>Try again</button>
		</div>
	{/if}
</div>
