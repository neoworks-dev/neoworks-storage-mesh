<script lang="ts">
	/**
	 * A labelled text input, built from the design system's tokens. The
	 * published `@neoworks-dev/ui` (0.1.0) has no text field yet; this takes
	 * the prop names of the one in its repository, so that it can be swapped
	 * for the package's own once that is released.
	 */
	import type { HTMLInputAttributes } from 'svelte/elements';

	let {
		value = $bindable(''),
		label,
		supportingText = undefined,
		...rest
	}: {
		value?: string;
		/** Names the field, above it. */
		label: string;
		/** One short line under the field, for what the label cannot say. */
		supportingText?: string;
	} & Omit<HTMLInputAttributes, 'value' | 'children' | 'class'> = $props();

	const fieldId = $props.id();
</script>

<div class="flex w-full flex-col gap-1.5">
	<label for={fieldId} class="text-sm font-medium text-default">{label}</label>
	<input
		id={fieldId}
		bind:value
		aria-describedby={supportingText === undefined ? undefined : `${fieldId}-supporting`}
		class="h-11 w-full min-w-0 rounded-lg border border-line bg-input px-3 text-base text-default transition duration-fast hover:border-line-strong focus:border-line-strong focus:shadow-[var(--ring)] disabled:opacity-30"
		{...rest}
	/>
	{#if supportingText !== undefined}
		<p id="{fieldId}-supporting" class="text-xs text-muted">{supportingText}</p>
	{/if}
</div>
