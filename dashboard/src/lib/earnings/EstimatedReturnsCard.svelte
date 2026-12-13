<script lang="ts">
	/**
	 * What the node's space would earn at its price. The class, the price and
	 * the sizes are facts; the two amounts are estimates and are set apart and
	 * labelled so they are not read as earnings.
	 */
	import { resolve } from '$app/paths';

	import type { EstimatedReturns } from '../api.ts';
	import { formatBytes, formatClass, formatEuros, formatPricePerTb, formatTokens } from '../format.ts';

	let { returns }: { returns: EstimatedReturns } = $props();
</script>

<section class="card" aria-labelledby="returns-heading">
	<h2 id="returns-heading">Estimated returns</h2>

	<dl class="facts">
		<div>
			<dt>Price class</dt>
			<dd>{returns.class === null ? 'None yet' : formatClass(returns.class)}</dd>
		</div>
		<div>
			<dt>Price</dt>
			<dd>
				{returns.tokens_per_tb_month === null
					? 'Not known yet'
					: formatPricePerTb(returns.tokens_per_tb_month)}
			</dd>
		</div>
		<div>
			<dt>Space offered</dt>
			<dd>{returns.offered_bytes === null ? 'Not set' : formatBytes(returns.offered_bytes)}</dd>
		</div>
		<div>
			<dt>Space in use</dt>
			<dd>{formatBytes(returns.used_bytes)}</dd>
		</div>
	</dl>

	{#if returns.class === null}
		<p class="notice">
			The coordinator lists no price class for this node yet. That happens while the node is not
			registered, not reliable enough for any class, or the coordinator cannot be reached.
		</p>
	{/if}

	<div class="estimates">
		<div class="estimate">
			<span class="tag">Estimate</span>
			<span class="label">A month if users fill your space</span>
			{#if returns.estimated_microtokens_per_month_if_full === null}
				<span class="value none">Not available</span>
				<span class="muted small">
					{#if returns.offered_bytes === null}
						Needs the space you offer. <a href={resolve('/(app)')}>Set it on the Overview</a>.
					{:else}
						Needs a price, which the coordinator has not given yet.
					{/if}
				</span>
			{:else}
				<span class="value">{formatEuros(returns.estimated_microtokens_per_month_if_full)}</span>
				<span class="tokens">{formatTokens(returns.estimated_microtokens_per_month_if_full)}</span>
			{/if}
		</div>

		<div class="estimate">
			<span class="tag">Estimate</span>
			<span class="label">A month at your current use</span>
			{#if returns.estimated_microtokens_per_month_at_current_use === null}
				<span class="value none">Not available</span>
				<span class="muted small">Needs a price, which the coordinator has not given yet.</span>
			{:else}
				<span class="value"
					>{formatEuros(returns.estimated_microtokens_per_month_at_current_use)}</span
				>
				<span class="tokens">{formatTokens(returns.estimated_microtokens_per_month_at_current_use)}</span>
			{/if}
		</div>
	</div>

	<p class="muted small">{returns.note}</p>
</section>

<style>
	.estimates {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(13rem, 1fr));
		gap: var(--gap);
	}

	/* A dashed border and a tag, so an estimate is not read as money earned. */
	.estimate {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: 0.1rem;
		padding: 0.9rem;
		border: 1px dashed var(--muted);
		border-radius: 0.5rem;
	}

	.tag {
		font-size: 0.75rem;
		font-weight: 600;
		text-transform: uppercase;
		letter-spacing: 0.04em;
		color: var(--accent);
		background: var(--accent-soft);
		padding: 0.05rem 0.45rem;
		border-radius: 999px;
		margin-bottom: 0.3rem;
	}

	.label {
		color: var(--muted);
		font-size: 0.875rem;
	}

	.value {
		font-size: 1.6rem;
		font-weight: 600;
		font-variant-numeric: tabular-nums;
		line-height: 1.2;
	}

	.value.none {
		font-size: 1.1rem;
		font-weight: 500;
		color: var(--muted);
	}

	.tokens {
		font-weight: 500;
		font-variant-numeric: tabular-nums;
	}
</style>
