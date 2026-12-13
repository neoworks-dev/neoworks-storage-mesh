<script lang="ts">
	/** The wizard's steps as a row of bars, with the current step named above them. */
	import type { WizardStep } from './wizard.ts';

	let { steps }: { steps: WizardStep[] } = $props();

	const barColors = {
		done: 'bg-success',
		current: 'bg-fill',
		upcoming: 'bg-pressed'
	};

	// Once everything is done no step is current, and the last one is named.
	let shownIndex = $derived.by(() => {
		const currentIndex = steps.findIndex((step) => step.state === 'current');
		return currentIndex === -1 ? steps.length - 1 : currentIndex;
	});
</script>

<div class="flex flex-col gap-2">
	<div class="flex items-baseline justify-between text-body-small">
		<span class="font-medium">{steps[shownIndex]?.label}</span>
		<span class="text-caption text-muted">{shownIndex + 1} of {steps.length}</span>
	</div>
	<ol class="flex gap-1.5" aria-label="Setup steps">
		{#each steps as step (step.view)}
			<li
				class="h-1 flex-1 rounded-full {barColors[step.state]}"
				aria-current={step.state === 'current' ? 'step' : undefined}
			>
				<span class="sr-only">{step.label}</span>
			</li>
		{/each}
	</ol>
</div>
