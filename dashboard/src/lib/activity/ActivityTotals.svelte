<script lang="ts">
	/** Everything the node counted since it started counting, with the audit pass rate. */
	import { Card, SectionHeader } from '@neoworks-dev/ui';

	import type { NodeActivity } from '../api.ts';
	import { formatCount, formatDateTime, formatPassRate } from '../format.ts';
	import Figure from '../status/Figure.svelte';

	let { activity }: { activity: NodeActivity } = $props();

	let totals = $derived(activity.totals);
	let passRate = $derived(formatPassRate(totals.audits_passed, totals.audits_asked));
</script>

<section>
	<SectionHeader title="Totals">
		{#snippet action()}
			<span class="text-muted">Since {formatDateTime(activity.counting_since)}</span>
		{/snippet}
	</SectionHeader>

	<Card surface="elevated" padding="lg">
		<div class="grid grid-cols-2 gap-x-3 gap-y-5 sm:grid-cols-4">
			<Figure value={formatCount(totals.pieces_stored)} label="Pieces stored" />
			<Figure value={formatCount(totals.repairs_received)} label="Repairs" />
			<Figure value={formatCount(totals.renewals)} label="Renewals" />
			<Figure
				value={passRate ?? '–'}
				label="Audits passed"
				detail={passRate === null
					? 'None yet'
					: `${formatCount(totals.audits_passed)} of ${formatCount(totals.audits_asked)}`}
			/>
		</div>
	</Card>
</section>
