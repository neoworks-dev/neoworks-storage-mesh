<script lang="ts">
	/** The frame of the pages before sign-in: setup and login. */
	let { children } = $props();
</script>

<main class="auth">
	<p class="brand">Node dashboard</p>
	{@render children()}
</main>

<style>
	.auth {
		max-width: 26rem;
		margin: 0 auto;
		padding: 3rem 1rem;
		display: flex;
		flex-direction: column;
		gap: 1.25rem;
	}

	.brand {
		font-weight: 600;
		color: var(--muted);
		letter-spacing: 0.02em;
	}
</style>
