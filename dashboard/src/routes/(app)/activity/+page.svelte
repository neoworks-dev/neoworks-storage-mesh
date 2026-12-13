<script lang="ts">
	/** Activity: what the node stored, renewed and answered, in all and hour by hour. */
	import { ProgressIndicator, SectionHeader } from '@neoworks-dev/ui';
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

<div class="flex flex-col gap-4">
	{#if loadError !== null}
		<p class="text-body-small text-danger" role="alert">{loadError}</p>
	{:else if activity === null}
		<ProgressIndicator label="Loading" />
	{:else}
		{@const hours = activity.hours}
		{@const hourStarts = hours.map((hour) => hour.hour_start)}
		<ActivityTotals {activity} />

		<section>
			<SectionHeader title="Last 24 hours" />

			<div class="grid gap-4 sm:grid-cols-2">
				<HourlyChart
					title="Pieces stored"
					{hourStarts}
					series={[
						{
							label: 'Stored',
							tone: 'lake',
							values: hours.map((hour) => hour.pieces_stored)
						}
					]}
				/>
				<HourlyChart
					title="Repairs"
					{hourStarts}
					series={[
						{
							label: 'Repaired',
							tone: 'lake',
							values: hours.map((hour) => hour.repairs_received)
						}
					]}
				/>
				<HourlyChart
					title="Renewals"
					{hourStarts}
					series={[
						{
							label: 'Renewed',
							tone: 'lake',
							values: hours.map((hour) => hour.renewals)
						}
					]}
				/>
				<HourlyChart
					title="Audits"
					{hourStarts}
					series={[
						{
							label: 'Passed',
							tone: 'lake',
							values: hours.map((hour) => hour.audits_passed)
						},
						{
							label: 'Not passed',
							tone: 'rock',
							// Never below zero, so a count that is briefly behind cannot draw a bar upside down.
							values: hours.map((hour) => Math.max(0, hour.audits_asked - hour.audits_passed))
						}
					]}
				/>
			</div>
		</section>
	{/if}
</div>
