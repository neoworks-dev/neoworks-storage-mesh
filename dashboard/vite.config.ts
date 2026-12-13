import adapter from '@sveltejs/adapter-static';
import { sveltekit } from '@sveltejs/kit/vite';
import tailwindcss from '@tailwindcss/vite';
import { defineConfig } from 'vite';

export default defineConfig({
	plugins: [
		tailwindcss(),
		sveltekit({
			// A single-page app: the node answers every path that is not a file
			// with `index.html`, so that one page draws every route.
			adapter: adapter({
				pages: 'build',
				assets: 'build',
				fallback: 'index.html',
				strict: true
			})
		})
	],
	resolve: {
		// When `@neoworks-dev/ui` is linked from a checkout of the design
		// system, its imports would otherwise resolve from that checkout, which
		// can lack them or bring a second copy of Svelte.
		dedupe: ['svelte', 'phosphor-svelte', 'chart.js']
	},
	server: {
		// `npm run dev` serves the pages itself and sends API calls to a
		// running node; start it with `--dashboard-listen 127.0.0.1:7101`.
		proxy: {
			'/api': 'http://127.0.0.1:7101'
		}
	}
});
