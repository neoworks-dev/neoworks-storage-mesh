<script lang="ts">
	/** The last screen: what was set up, and the way on to the Overview. */
	import { Button, Card, List, ListItem } from '@neoworks-dev/ui';
	import CheckCircleIcon from 'phosphor-svelte/lib/CheckCircleIcon';

	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';

	import type { OnboardingStatus } from '../api.ts';
	import { formatBitsPerSecond, formatBytes } from '../format.ts';

	let { status }: { status: OnboardingStatus } = $props();

	let speedTest = $derived(status.speed_test);

	/** The measured speeds as one value, such as `42 Mbit/s up, 80 Mbit/s down`. */
	let connection = $derived.by(() => {
		if (speedTest?.upload_bits_per_second == null) {
			return 'Not measured';
		}
		const upload = `${formatBitsPerSecond(speedTest.upload_bits_per_second)} up`;
		if (speedTest.download_bits_per_second == null) {
			return upload;
		}
		return `${upload}, ${formatBitsPerSecond(speedTest.download_bits_per_second)} down`;
	});
</script>

<Card variant="elevated" padding="lg">
	<div class="flex flex-col gap-5">
		<div class="flex items-center gap-3">
			<CheckCircleIcon size={28} weight="fill" class="shrink-0 text-success" />
			<h2 class="text-title">Your node is set up</h2>
		</div>

		<List variant="card" dividers>
			<ListItem headline={connection} supportingText="Connection" lines={1} />
			<ListItem headline={status.account_email ?? 'Linked'} supportingText="Account" lines={1} />
			<ListItem
				headline={status.offered_bytes === null ? 'Not set' : formatBytes(status.offered_bytes)}
				supportingText="Space offered"
				lines={1}
			/>
		</List>

		<Button variant="primary" full onclick={() => goto(resolve('/(app)'))}>Open overview</Button>
	</div>
</Card>
