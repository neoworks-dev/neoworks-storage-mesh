<script lang="ts">
	/**
	 * Onboarding: measure the connection, see what the node could earn, link
	 * the NeoWorks account and choose the space. The node says which step
	 * comes next, so a reload resumes where the operator left off.
	 */
	import { onMount } from 'svelte';

	import { getOnboarding, type OnboardingStatus } from '#lib/api.ts';
	import { describeFailure } from '#lib/failure.ts';
	import AccountStep from '#lib/onboarding/AccountStep.svelte';
	import DoneStep from '#lib/onboarding/DoneStep.svelte';
	import EstimateStep from '#lib/onboarding/EstimateStep.svelte';
	import SpaceStep from '#lib/onboarding/SpaceStep.svelte';
	import SpeedTestStep from '#lib/onboarding/SpeedTestStep.svelte';
	import StepIndicator from '#lib/onboarding/StepIndicator.svelte';
	import {
		currentView,
		speedTestPassed,
		startingBytes,
		wizardSteps
	} from '#lib/onboarding/wizard.ts';

	let status = $state<OnboardingStatus | null>(null);
	let loadError = $state<string | null>(null);

	/** Whether the estimate is on screen, which the node has no step for. */
	let estimateOpen = $state(false);

	/** The space tried in the estimate step, which the space step starts from. */
	let spaceBytes = $state<number | null>(null);

	let view = $derived(status === null ? null : currentView(status, estimateOpen));

	onMount(load);

	async function load() {
		loadError = null;
		try {
			const loaded = await getOnboarding();
			spaceBytes = startingBytes(loaded);
			status = loaded;
		} catch (caught) {
			loadError = describeFailure(caught).message;
		}
	}

	/** A speed test ran. One that passed leads to the estimate before the account. */
	function takeSpeedTest(next: OnboardingStatus) {
		status = next;
		estimateOpen = speedTestPassed(next);
	}

	function takeStatus(next: OnboardingStatus) {
		status = next;
	}
</script>

<svelte:head>
	<title>Onboarding · Node dashboard</title>
</svelte:head>

<div class="page">
	<div class="page-header">
		<h1>Onboarding</h1>
		<p class="muted">Measure your connection, link your NeoWorks account and choose the space to offer.</p>
	</div>

	{#if loadError !== null}
		<p class="notice error" role="alert">{loadError}</p>
		<button type="button" class="secondary" onclick={load}>Try again</button>
	{:else if status === null || view === null}
		<p class="muted">Loading…</p>
	{:else}
		<StepIndicator steps={wizardSteps(view)} />

		{#if view === 'speed_test'}
			<SpeedTestStep {status} onstatus={takeSpeedTest} />
		{:else if view === 'estimate'}
			<EstimateStep {status} bind:bytes={spaceBytes} oncontinue={() => (estimateOpen = false)} />
		{:else if view === 'account'}
			<AccountStep onstatus={takeStatus} />
		{:else if view === 'space'}
			<SpaceStep bind:bytes={spaceBytes} onstatus={takeStatus} />
		{:else}
			<DoneStep {status} />
		{/if}
	{/if}
</div>
