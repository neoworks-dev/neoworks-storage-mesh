<script lang="ts">
	/**
	 * Counts down to a moment, in words ("1 minute 30 seconds"), and says so
	 * when it arrives. Shown after the node asked for a wait.
	 */
	import { formatWait } from './format';

	let { until, ondone }: { until: number; ondone: () => void } = $props();

	let now = $state(Date.now());
	let secondsLeft = $derived(Math.max(0, Math.ceil((until - now) / 1000)));

	$effect(() => {
		const timer = setInterval(() => {
			now = Date.now();
			if (now >= until) {
				clearInterval(timer);
				ondone();
			}
		}, 500);
		return () => clearInterval(timer);
	});
</script>

<span aria-live="off">{formatWait(secondsLeft)}</span>
