<script lang="ts">
	/** The last screen: what was set up, and the way on to the Overview. */
	import { Button, Card, IconCircle, ListRow } from '@neoworks-dev/ui';
	import CheckIcon from 'phosphor-svelte/lib/CheckIcon';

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

<Card surface="elevated" padding="lg">
	<div class="flex flex-col gap-5">
		<div class="flex items-center gap-3">
			<IconCircle icon={CheckIcon} tone="green" />
			<h2 class="text-xl font-semibold text-default">Your node is set up</h2>
		</div>

		<div class="flex flex-col gap-2">
			<ListRow title={connection} subtitle="Connection" />
			<ListRow title={status.account_email ?? 'Linked'} subtitle="Account" />
			<ListRow
				title={status.offered_bytes === null ? 'Not set' : formatBytes(status.offered_bytes)}
				subtitle="Space offered"
			/>
		</div>

		<Button variant="primary" full onclick={() => goto(resolve('/(app)'))}>Open overview</Button>
	</div>
</Card>
