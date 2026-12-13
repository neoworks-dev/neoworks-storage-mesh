<script lang="ts">
	/** The frame of the pages before sign-in: setup and login. */
	import { Card } from '@neoworks-dev/ui';

	let { children } = $props();
</script>

<main class="mx-auto flex min-h-dvh w-full max-w-sm flex-col justify-center gap-4 p-4">
	<p class="text-center text-body-small font-medium text-muted">Node dashboard</p>
	<Card variant="elevated" padding="lg">
		<div class="flex flex-col gap-5">
			{@render children()}
		</div>
	</Card>
</main>
