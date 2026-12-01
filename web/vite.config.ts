import tailwindcss from '@tailwindcss/vite';
import adapter from '@sveltejs/adapter-static';
import { sveltekit } from '@sveltejs/kit/vite';
import { defineConfig } from 'vite';

const api = `http://${process.env.KIBOTOS_BIND ?? '127.0.0.1:3000'}`;

export default defineConfig({
	plugins: [
		tailwindcss(),
		sveltekit({
			compilerOptions: {
				runes: ({ filename }) =>
					filename.split(/[/\\]/).includes('node_modules') ? undefined : true
			},
			adapter: adapter({ fallback: 'index.html' })
		})
	],
	server: {
		proxy: {
			'^/api([/?]|$)': api,
			'^/(healthz|readyz)([?]|$)': api,
			'^/[^/]+/[^/]+/(info/refs|git-upload-pack|git-receive-pack)([?]|$)': api
		}
	}
});
