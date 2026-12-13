<script lang="ts">
	/** A section whose page is not built yet: its title and what it will show. */
	let { title, description }: { title: string; description: string } = $props();
</script>

<svelte:head>
	<title>{title} · Node dashboard</title>
</svelte:head>

<div class="page">
	<div class="page-header">
		<h1>{title}</h1>
		<p class="muted">{description}</p>
	</div>

	<div class="card">
		<p>This page comes next. The node's API for it is ready; the page is not built yet.</p>
	</div>
</div>
