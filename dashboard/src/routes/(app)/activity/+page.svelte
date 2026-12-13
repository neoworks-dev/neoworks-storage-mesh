<script lang="ts">
	/** Activity: what the node stored, renewed and answered, in all and hour by hour. */
	import { SectionHeader } from '@neoworks-dev/ui';
	import { onMount } from 'svelte';

	import { getActivity, type NodeActivity } from '#lib/api.ts';
	import ActivityTotals from '#lib/activity/ActivityTotals.svelte';
	import HourlyChart from '#lib/activity/HourlyChart.svelte';
	import { describeFailure } from '#lib/failure.ts';
	import Loading from '#lib/status/Loading.svelte';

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
	<h1 class="text-xl font-semibold text-default">Activity</h1>

	{#if loadError !== null}
		<p class="text-sm text-red" role="alert">{loadError}</p>
	{:else if activity === null}
		<Loading />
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
					layers={[
						{
							label: 'Stored',
							tone: 'blue',
							values: hours.map((hour) => hour.pieces_stored)
						}
					]}
				/>
				<HourlyChart
					title="Repairs"
					{hourStarts}
					layers={[
						{
							label: 'Repaired',
							tone: 'blue',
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
							tone: 'blue',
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
							tone: 'green',
							values: hours.map((hour) => hour.audits_passed)
						},
						{
							label: 'Not passed',
							tone: 'red',
							// Never below zero, so a count that is briefly behind cannot draw a bar upside down.
							values: hours.map((hour) => Math.max(0, hour.audits_asked - hour.audits_passed))
						}
					]}
				/>
			</div>
		</section>
	{/if}
</div>
