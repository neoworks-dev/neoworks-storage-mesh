<script lang="ts">
	/** Where the wizard is: the current step named above a bar that fills as the steps go by. */
	import { ProgressIndicator } from '@neoworks-dev/ui';

	import type { WizardStep } from './wizard.ts';

	let { steps }: { steps: WizardStep[] } = $props();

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
	<ProgressIndicator label="Setup steps" value={shownIndex + 1} max={steps.length} />
</div>
