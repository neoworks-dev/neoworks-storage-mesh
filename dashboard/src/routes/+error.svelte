<script lang="ts">
	import { page } from '$app/state';
</script>

<svelte:head>
	<title>Node dashboard</title>
</svelte:head>

<main class="error-page">
	<div class="card">
		<h1>The dashboard cannot load</h1>
		<p>{page.error?.message ?? 'Something went wrong.'}</p>
		<button type="button" onclick={() => location.reload()}>Try again</button>
	</div>
</main>

<style>
	.error-page {
		max-width: 28rem;
		margin: 0 auto;
		padding: 3rem 1rem;
	}
</style>
