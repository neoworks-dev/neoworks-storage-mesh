<script lang="ts">
	/**
	 * What the operator's account keeps in the mesh, from the node's last read
	 * of the account's index. The node only reads, so this is status and
	 * nothing here changes the account.
	 */
	import { Card } from '@neoworks-dev/ui';

	import type { AccountFiles } from '../api.ts';
	import {
		formatBytes,
		formatCount,
		formatDateTime,
		formatRelative,
		formatSpan
	} from '../format.ts';
	import Figure from '../status/Figure.svelte';

	let { files, readAt }: { files: AccountFiles; readAt: number | null } = $props();

	let nowSeconds = Math.floor(Date.now() / 1000);

	/** The moments listed under the figures, each with a fallback for when it has not happened. */
	let moments = $derived([
		{ label: 'Next renewal', unixSeconds: files.earliest_renew_by, missing: 'No files' },
		{ label: 'Index changed', unixSeconds: files.index_changed_at, missing: 'Nothing saved' },
		{ label: 'Last read', unixSeconds: readAt, missing: 'Not yet' }
	]);
</script>

<Card surface="elevated" padding="lg">
	<div class="flex flex-col gap-5">
		<div class="grid grid-cols-3 gap-3">
			<Figure value={formatCount(files.file_count)} label="Files" />
			<Figure value={formatBytes(files.total_bytes)} label="Total size" />
			<Figure
				value={formatCount(files.files_at_risk)}
				label="At risk"
				detail="Due within {formatSpan(files.risk_window_seconds)}"
				tone={files.files_at_risk > 0 ? 'amber' : 'default'}
			/>
		</div>

		<dl class="flex flex-col divide-y divide-line-faint text-sm">
			{#each moments as moment (moment.label)}
				<div class="flex items-baseline justify-between gap-3 py-2.5">
					<dt class="text-muted">{moment.label}</dt>
					{#if moment.unixSeconds === null}
						<dd class="text-dim">{moment.missing}</dd>
					{:else}
						<dd class="flex flex-col items-end">
							<span class="text-default">{formatRelative(moment.unixSeconds, nowSeconds)}</span>
							<span class="text-xs text-dim">{formatDateTime(moment.unixSeconds)}</span>
						</dd>
					{/if}
				</div>
			{/each}
		</dl>
	</div>
</Card>
