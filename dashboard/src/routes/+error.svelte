<script lang="ts">
	import { Button, Card } from '@neoworks-dev/ui';

	import { page } from '$app/state';
</script>

<svelte:head>
	<title>Node dashboard</title>
</svelte:head>

<main class="mx-auto flex min-h-dvh w-full max-w-sm flex-col justify-center p-4">
	<Card surface="elevated" padding="lg">
		<div class="flex flex-col gap-5">
			<h1 class="text-xl font-semibold text-default">The dashboard cannot load</h1>
			<p class="text-sm text-muted">{page.error?.message ?? 'Something went wrong.'}</p>
			<Button variant="primary" full onclick={() => location.reload()}>Try again</Button>
		</div>
	</Card>
</main>
