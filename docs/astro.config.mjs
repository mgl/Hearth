// @ts-check
import { defineConfig } from 'astro/config';
import { satteri } from '@astrojs/markdown-satteri';
import starlight from '@astrojs/starlight';
import { tableLabels } from './src/plugins/table-labels.mjs';

// Served by GitHub Pages at https://mgl.github.io/Hearth/ (.github/workflows/docs.yml).
// Pages takes the case of the repository's name into account.
export default defineConfig({
	site: 'https://mgl.github.io',
	base: '/Hearth',
	markdown: { processor: satteri({ hastPlugins: [tableLabels] }) },
	integrations: [
		starlight({
			title: 'Hearth',
			description: 'Discord, the way it should be. End-to-end encrypted, no account, no identity check.',
			logo: { src: './src/assets/hearth.svg' },
			favicon: '/favicon.svg',
			head: [
				{ tag: 'meta', attrs: { property: 'og:image', content: 'https://mgl.github.io/Hearth/social.png' } },
				{ tag: 'meta', attrs: { name: 'twitter:image', content: 'https://mgl.github.io/Hearth/social.png' } },
			],
			social: [{ icon: 'github', label: 'GitHub', href: 'https://github.com/mgl/hearth' }],
			editLink: { baseUrl: 'https://github.com/mgl/hearth/edit/main/docs/' },
			lastUpdated: true,
			components: { Hero: './src/components/Hero.astro' },
			// Long commands wrap, so that they can be read on a phone
			expressiveCode: { defaultProps: { wrap: true, hangingIndent: 2 } },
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
