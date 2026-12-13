<script lang="ts">
	/**
	 * A count for each hour as bars, in a card with its title. One series per
	 * kind of count; several series sit side by side within an hour.
	 */
	import { BarChart, Card, SectionHeader, type BarChartSeries } from '@neoworks-dev/ui';

	import { formatClockTime, formatCount } from '../format.ts';

	let {
		title,
		hourStarts,
		series
	}: {
		title: string;
		/** The start of each hour, in the order of every series' values. */
		hourStarts: number[];
		series: BarChartSeries[];
	} = $props();

	let total = $derived(
		series.reduce((sum, entry) => sum + entry.values.reduce((a, b) => a + b, 0), 0)
	);

	/** The words a screen reader gets instead of the bars. */
	let summary = $derived(
		`${title} for each of the last ${hourStarts.length} hours. ` +
			series
				.map(
					(entry) =>
						`${entry.label}: ${formatCount(entry.values.reduce((a, b) => a + b, 0))}.`
				)
				.join(' ')
	);
</script>

<Card variant="elevated" class="min-w-0">
	<SectionHeader level={3} {title} />
	{#if total === 0}
		<!-- With nothing counted the chart's axis would run in steps of 0.5, so it is left out. -->
		<p class="text-caption text-faint">No activity</p>
	{:else}
		<BarChart
			labels={hourStarts.map(formatClockTime)}
			{series}
			decimals={0}
			ariaLabel={summary}
		/>
	{/if}
</Card>
