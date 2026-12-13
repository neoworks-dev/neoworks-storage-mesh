<script lang="ts">
	/** The frame of every page after sign-in: the title, the sections and sign-out. */
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { logOut } from '#lib/api.ts';
	import { describeFailure } from '#lib/failure.ts';

	let { children } = $props();

	const sections = [
		{ id: '/(app)', label: 'Overview' },
		{ id: '/(app)/onboarding', label: 'Onboarding' },
		{ id: '/(app)/earnings', label: 'Earnings' },
		{ id: '/(app)/activity', label: 'Activity' },
		{ id: '/(app)/account', label: 'Account' }
	] as const;

	let sectionBar = $state<HTMLElement | null>(null);
	let signingOut = $state(false);
	let signOutError = $state<string | null>(null);

	// The bar scrolls sideways on a phone and opens scrolled to the left, so
	// the current section could sit out of view. Reading the route id makes
	// this run again whenever the page changes. `block: 'nearest'` keeps the
	// page itself from scrolling up or down.
	$effect(() => {
		// The id is read only to subscribe to it, as the effect has no other
		// dependency on the route.
		void page.route.id;
		const currentLink = sectionBar?.querySelector('a[aria-current="page"]');
		currentLink?.scrollIntoView({ block: 'nearest', inline: 'center' });
	});

	async function signOut() {
		signingOut = true;
		signOutError = null;
		try {
			await logOut();
		} catch (caught) {
			// Staying signed in is not what was asked for, so say so rather
			// than showing the login page, which would send the person back.
			signOutError = describeFailure(caught).message;
			signingOut = false;
			return;
		}
		await goto(resolve('/(auth)/login'), { invalidateAll: true });
		signingOut = false;
	}
</script>

<div class="shell">
	<header>
		<div class="header-row">
			<span class="brand">Node dashboard</span>
			<button type="button" class="secondary" onclick={signOut} disabled={signingOut}>
				Sign out
			</button>
		</div>
		{#if signOutError !== null}
			<p class="notice error" role="alert">Could not sign out. {signOutError}</p>
		{/if}
		<nav aria-label="Sections" bind:this={sectionBar}>
			{#each sections as section (section.id)}
				<a
					href={resolve(section.id)}
					aria-current={page.route.id === section.id ? 'page' : undefined}
				>
					{section.label}
				</a>
			{/each}
		</nav>
	</header>

	<main>
		{@render children()}
	</main>
</div>

<style>
	.shell {
		max-width: 48rem;
		margin: 0 auto;
		padding: 1rem 1rem 3rem;
		display: flex;
		flex-direction: column;
		gap: 1.5rem;
	}

	header {
		display: flex;
		flex-direction: column;
		gap: 0.75rem;
	}

	.header-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 1rem;
	}

	.brand {
		font-weight: 700;
		font-size: 1.1rem;
	}

	.header-row button {
		padding: 0.4rem 0.8rem;
		font-size: 0.9rem;
	}

	/* On a phone the sections scroll sideways instead of wrapping. */
	nav {
		display: flex;
		gap: 0.25rem;
		overflow-x: auto;
		border-bottom: 1px solid var(--border);
		scrollbar-width: none;
	}

	nav a {
		flex: none;
		padding: 0.6rem 0.8rem;
		color: var(--muted);
		text-decoration: none;
		font-weight: 500;
		border-bottom: 2px solid transparent;
		margin-bottom: -1px;
	}

	nav a:hover {
		color: var(--text);
	}

	nav a[aria-current='page'] {
		color: var(--accent);
		border-bottom-color: var(--accent);
	}
</style>
