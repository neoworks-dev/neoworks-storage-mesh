<script lang="ts">
	/** Activity: what the node stored, renewed and answered, in all and hour by hour. */
	import { onMount } from 'svelte';

	import { getActivity, type NodeActivity } from '#lib/api.ts';
	import ActivityTotals from '#lib/activity/ActivityTotals.svelte';
	import HourlyChart from '#lib/activity/HourlyChart.svelte';
	import { describeFailure } from '#lib/failure.ts';

	let activity = $state<NodeActivity | null>(null);
	let loadError = $state<string | null>(null);

	onMount(async () => {
		try {
			activity = await getActivity();
		} catch (caught) {
			loadError = describeFailure(caught).message;
		}
	});
</script>

<svelte:head>
	<title>Activity · Node dashboard</title>
</svelte:head>

<div class="page">
	<div class="page-header">
		<h1>Activity</h1>
		<p class="muted">What your node stored, repaired, renewed and answered.</p>
	</div>

	{#if loadError !== null}
		<p class="notice error" role="alert">{loadError}</p>
	{:else if activity === null}
		<p class="muted">Loading…</p>
	{:else}
		{@const hours = activity.hours}
		{@const hourStarts = hours.map((hour) => hour.hour_start)}
		<ActivityTotals {activity} />

		<section class="charts" aria-labelledby="hours-heading">
			<div>
				<h2 id="hours-heading">The last 24 hours</h2>
				<p class="muted small">
					One bar for each hour, in your browser's time. The last bar is the hour that is still
					going on.
				</p>
			</div>

			<HourlyChart
				title="Pieces stored"
				{hourStarts}
				layers={[
					{
						label: 'Stored',
						tone: 'good',
						values: hours.map((hour) => hour.pieces_stored)
					}
				]}
			/>
			<HourlyChart
				title="Repairs received"
				{hourStarts}
				layers={[
					{
						label: 'Repaired',
						tone: 'good',
						values: hours.map((hour) => hour.repairs_received)
					}
				]}
			/>
			<HourlyChart
				title="Renewals"
				{hourStarts}
				layers={[
					{
						label: 'Renewed',
						tone: 'good',
						values: hours.map((hour) => hour.renewals)
					}
				]}
			/>
			<HourlyChart
				title="Audits"
				{hourStarts}
				layers={[
					{
						label: 'Passed',
						tone: 'good',
						values: hours.map((hour) => hour.audits_passed)
					},
					{
						label: 'Not passed',
						tone: 'bad',
						// Never below zero, so a count that is briefly behind cannot draw a bar upside down.
						values: hours.map((hour) => Math.max(0, hour.audits_asked - hour.audits_passed))
					}
				]}
			/>
		</section>
	{/if}
</div>

<style>
	.charts {
		display: flex;
		flex-direction: column;
		gap: var(--gap);
	}
</style>
