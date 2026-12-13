<script lang="ts">
	/** Everything the node counted since it started counting, with the audit pass rate. */
	import type { NodeActivity } from '../api.ts';
	import { formatCount, formatDateTime, formatPassRate } from '../format.ts';

	let { activity }: { activity: NodeActivity } = $props();

	let totals = $derived(activity.totals);
	let passRate = $derived(formatPassRate(totals.audits_passed, totals.audits_asked));
</script>

<section class="card" aria-labelledby="totals-heading">
	<h2 id="totals-heading">In all</h2>
	<p class="muted small">Counted since {formatDateTime(activity.counting_since)}.</p>

	<div class="totals">
		<div class="figure">
			<span class="label">Pieces stored</span>
			<span class="value">{formatCount(totals.pieces_stored)}</span>
		</div>
		<div class="figure">
			<span class="label">Repairs received</span>
			<span class="value">{formatCount(totals.repairs_received)}</span>
		</div>
		<div class="figure">
			<span class="label">Renewals</span>
			<span class="value">{formatCount(totals.renewals)}</span>
		</div>
		<div class="figure">
			<span class="label">Audits asked</span>
			<span class="value">{formatCount(totals.audits_asked)}</span>
		</div>
		<div class="figure">
			<span class="label">Audits passed</span>
			<span class="value">{formatCount(totals.audits_passed)}</span>
		</div>
		<div class="figure">
			<span class="label">Pass rate</span>
			{#if passRate === null}
				<span class="value none">No audits yet</span>
			{:else}
				<span class="value">{passRate}</span>
			{/if}
		</div>
	</div>

	<ul class="muted small notes">
		<li>
			A piece counts as stored when the node did not hold it before. Storing a piece again only
			extends its lease, which counts as a renewal.
		</li>
		<li>
			A repair is a piece your coordinator rebuilt after another node lost it, and stored on yours.
			It counts as a repair received, not as a piece stored. The coordinator signs its repairs, and
			your node counts only those signed by the coordinator it is registered with. A repair by
			another coordinator is counted among the pieces stored.
		</li>
		<li>
			An audit is a check that your node still has a piece. It is passed when the node answers
			with proofs made from the piece's own bytes. The node cannot see whether the asker accepted
			them, so a damaged piece may still fail with the asker. Audits asked minus audits passed
			is how often the node did not have the piece.
		</li>
	</ul>
</section>

<style>
	.totals {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(7.5rem, 1fr));
		gap: var(--gap);
	}

	/* Words in place of a number, such as "No audits yet", read smaller than a number. */
	.figure .value.none {
		font-size: 1.1rem;
		font-weight: 500;
		color: var(--muted);
		line-height: 1.9rem;
	}

	.notes {
		margin: 0;
		padding-left: 1.1rem;
		display: flex;
		flex-direction: column;
		gap: 0.4rem;
	}
</style>
