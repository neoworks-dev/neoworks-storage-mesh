<script lang="ts">
	/**
	 * The frame of every page after sign-in: the page's name and sign-out on
	 * top, the sections in a bar at the bottom on a phone and in a rail at the
	 * side on a wide screen.
	 */
	import { Button, NavBar, NavigationRail, TopAppBar, type NavItem } from '@neoworks-dev/ui';
	import ChartBarIcon from 'phosphor-svelte/lib/ChartBarIcon';
	import CoinsIcon from 'phosphor-svelte/lib/CoinsIcon';
	import HouseIcon from 'phosphor-svelte/lib/HouseIcon';
	import SignOutIcon from 'phosphor-svelte/lib/SignOutIcon';
	import UserIcon from 'phosphor-svelte/lib/UserIcon';

	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { logOut } from '#lib/api.ts';
	import { describeFailure } from '#lib/failure.ts';

	let { children } = $props();

	const sections: NavItem[] = [
		{ label: 'Overview', href: resolve('/(app)'), icon: HouseIcon },
		{ label: 'Earnings', href: resolve('/(app)/earnings'), icon: CoinsIcon },
		{ label: 'Activity', href: resolve('/(app)/activity'), icon: ChartBarIcon },
		{ label: 'Account', href: resolve('/(app)/account'), icon: UserIcon }
	];

	/** The name of each page, shown as the heading in the top bar. */
	const pageTitles: Record<string, string> = {
		'/(app)': 'Overview',
		'/(app)/earnings': 'Earnings',
		'/(app)/activity': 'Activity',
		'/(app)/account': 'Account',
		'/(app)/onboarding': 'Set up your node'
	};

	// The setup wizard is a focused flow, so it has no navigation.
	let onboarding = $derived(page.route.id === '/(app)/onboarding');

	let signingOut = $state(false);
	let signOutError = $state<string | null>(null);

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

<div class="flex min-h-dvh">
	{#if !onboarding}
		<!-- A rail beside the page from the `md` breakpoint (768px) up, as the other apps switch; a phone gets the bar below. -->
		<div class="sticky top-0 hidden h-dvh shrink-0 md:block">
			<NavigationRail items={sections} current={page.url.pathname} />
		</div>
	{/if}

	<div class="mx-auto flex min-w-0 max-w-3xl flex-1 flex-col gap-4 px-4 {onboarding ? 'pb-6' : 'pb-28 md:pb-8'}">
		<TopAppBar title={pageTitles[page.route.id ?? ''] ?? 'Node dashboard'} sticky={false}>
			{#snippet trailing()}
				<Button variant="ghost" size="sm" icon={SignOutIcon} onclick={signOut} disabled={signingOut}>
					Sign out
				</Button>
			{/snippet}
		</TopAppBar>
		{#if signOutError !== null}
			<p class="text-body-small text-danger" role="alert">Could not sign out. {signOutError}</p>
		{/if}

		<main>
			{@render children()}
		</main>
	</div>
</div>

{#if !onboarding}
	<div class="fixed inset-x-0 bottom-0 z-50 md:hidden">
		<NavBar items={sections} current={page.url.pathname} />
	</div>
{/if}
