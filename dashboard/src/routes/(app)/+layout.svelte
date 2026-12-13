<script lang="ts">
	/** The frame of every page after sign-in: sign-out on top, the sections in a bar below. */
	import { Button, NavBar, type NavItem } from '@neoworks-dev/ui';
	import ChartBarIcon from 'phosphor-svelte/lib/ChartBarIcon';
	import CoinsIcon from 'phosphor-svelte/lib/CoinsIcon';
	import HouseIcon from 'phosphor-svelte/lib/HouseIcon';
	import RocketIcon from 'phosphor-svelte/lib/RocketIcon';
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
		{ label: 'Onboarding', href: resolve('/(app)/onboarding'), icon: RocketIcon },
		{ label: 'Earnings', href: resolve('/(app)/earnings'), icon: CoinsIcon },
		{ label: 'Activity', href: resolve('/(app)/activity'), icon: ChartBarIcon },
		{ label: 'Account', href: resolve('/(app)/account'), icon: UserIcon }
	];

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

<div class="mx-auto flex min-h-dvh w-full max-w-3xl flex-col gap-4 px-4 pt-3 pb-28">
	<header class="flex items-center justify-between gap-3">
		<span class="text-sm font-medium text-muted">Node dashboard</span>
		<Button variant="ghost" size="sm" icon={SignOutIcon} onclick={signOut} disabled={signingOut}>
			Sign out
		</Button>
	</header>
	{#if signOutError !== null}
		<p class="text-sm text-red" role="alert">Could not sign out. {signOutError}</p>
	{/if}

	<!-- `legacy` carries the old page styles for the pages not yet built from the design system. -->
	<main class="legacy">
		{@render children()}
	</main>
</div>

<!-- Fixed to the bottom on every screen size; on a wide screen the bar stays a centred pill. -->
<div class="fixed inset-x-0 bottom-0 z-50 mx-auto w-full max-w-xl">
	<NavBar items={sections} current={page.url.pathname} />
</div>
