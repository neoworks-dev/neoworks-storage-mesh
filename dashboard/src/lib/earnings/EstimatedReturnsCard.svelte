<script lang="ts">
	/**
	 * What the node's space would earn at its price. The two amounts are
	 * estimates, and the badge says so, so they are not read as earnings.
	 */
	import { Card, SectionHeader, StatusBadge } from '@neoworks-dev/ui';

	import { resolve } from '$app/paths';
	import type { EstimatedReturns } from '../api.ts';
	import { formatClass, formatEuros, formatPricePerTb, formatTokens } from '../format.ts';
	import Figure from '../status/Figure.svelte';

	let { returns }: { returns: EstimatedReturns } = $props();
</script>

<section>
	<SectionHeader title="Estimated per month">
		{#snippet action()}
			<StatusBadge tone="blue">Estimate</StatusBadge>
		{/snippet}
	</SectionHeader>

	<Card surface="elevated" padding="lg">
		<div class="flex flex-col gap-5">
			<div class="grid grid-cols-2 gap-3">
				{#if returns.estimated_microtokens_per_month_if_full === null}
					<Figure value="–" label="If full" />
				{:else}
					<Figure
						value={formatEuros(returns.estimated_microtokens_per_month_if_full)}
						label="If full"
						detail={formatTokens(returns.estimated_microtokens_per_month_if_full)}
					/>
				{/if}

				{#if returns.estimated_microtokens_per_month_at_current_use === null}
					<Figure value="–" label="At current use" />
				{:else}
					<Figure
						value={formatEuros(returns.estimated_microtokens_per_month_at_current_use)}
						label="At current use"
						detail={formatTokens(returns.estimated_microtokens_per_month_at_current_use)}
					/>
				{/if}
			</div>

			<div class="flex flex-wrap items-center gap-x-3 gap-y-1 text-sm text-muted">
				{#if returns.class === null || returns.tokens_per_tb_month === null}
					<StatusBadge>No price yet</StatusBadge>
				{:else}
					<StatusBadge tone="violet">{formatClass(returns.class)}</StatusBadge>
					<span>{formatPricePerTb(returns.tokens_per_tb_month)}</span>
				{/if}
				{#if returns.offered_bytes === null}
					<a class="text-default underline" href={resolve('/(app)')}>Set space offered</a>
				{/if}
			</div>
		</div>
	</Card>
</section>
