<script lang="ts">
	/** The wizard's steps in a row, with those done ticked and the current one marked. */
	import type { WizardStep } from './wizard.ts';

	let { steps }: { steps: WizardStep[] } = $props();
</script>

<ol aria-label="Setup steps">
	{#each steps as step, index (step.view)}
		<li class={step.state} aria-current={step.state === 'current' ? 'step' : undefined}>
			<span class="marker">{step.state === 'done' ? '✓' : index + 1}</span>
			<span class="name">{step.label}</span>
		</li>
	{/each}
</ol>

<style>
	ol {
		list-style: none;
		margin: 0;
		padding: 0;
		display: flex;
		gap: 0.5rem;
	}

	li {
		flex: 1;
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 0.3rem;
		font-size: 0.875rem;
		color: var(--muted);
		/* The line to the next step runs from the middle of this marker. */
		position: relative;
	}

	li:not(:last-child)::after {
		content: '';
		position: absolute;
		top: 0.85rem;
		left: calc(50% + 1.1rem);
		right: calc(-50% + 1.1rem);
		height: 2px;
		background: var(--border);
	}

	li.done:not(:last-child)::after {
		background: var(--success);
	}

	.marker {
		width: 1.7rem;
		height: 1.7rem;
		border-radius: 50%;
		display: grid;
		place-items: center;
		font-weight: 600;
		border: 2px solid var(--border);
		background: var(--card);
	}

	li.done .marker {
		background: var(--success-soft);
		border-color: var(--success);
		color: var(--success);
	}

	li.current .marker {
		background: var(--accent);
		border-color: var(--accent);
		color: var(--accent-text);
	}

	li.current .name {
		color: var(--text);
		font-weight: 600;
	}

	/* On a phone only the current step keeps its name. */
	@media (max-width: 30rem) {
		li:not(.current) .name {
			display: none;
		}
	}
</style>
