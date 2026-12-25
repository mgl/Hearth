// @ts-check
import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';

// Served by GitHub Pages at https://mgl.github.io/hearth/ (.github/workflows/docs.yml)
export default defineConfig({
	site: 'https://mgl.github.io',
	base: '/hearth',
	integrations: [
		starlight({
			title: 'Hearth',
			description: 'Chat and voice in the style of Discord, written in Rust. End-to-end encrypted everywhere. No account.',
			logo: { src: './src/assets/hearth.svg' },
			favicon: '/favicon.svg',
			social: [{ icon: 'github', label: 'GitHub', href: 'https://github.com/mgl/hearth' }],
			editLink: { baseUrl: 'https://github.com/mgl/hearth/edit/main/docs/' },
			lastUpdated: true,
			customCss: ['./src/styles/custom.css'],
			sidebar: [
				{
					label: 'Start here',
					items: [
						{ slug: 'why' },
						{ slug: 'guides/quick-start' },
					],
				},
				{
					label: 'Guides',
					items: [
						{ label: 'Install', slug: 'guides/install' },
						{ slug: 'guides/user-guide' },
						{ slug: 'guides/deploy' },
						{ slug: 'guides/scale' },
						{ label: 'Build from source', slug: 'guides/build' },
					],
				},
				{
					label: 'Reference',
					items: [
						{ slug: 'reference/architecture' },
						{ slug: 'reference/security' },
						{ slug: 'reference/voice' },
						{ slug: 'reference/video' },
						{ slug: 'reference/bad-networks' },
						{ slug: 'reference/web' },
						{ slug: 'reference/testing' },
					],
				},
			],
		}),
	],
});
