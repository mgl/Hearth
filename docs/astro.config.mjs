// @ts-check
import { defineConfig } from 'astro/config';
import { satteri } from '@astrojs/markdown-satteri';
import starlight from '@astrojs/starlight';
import { tableLabels } from './src/plugins/table-labels.mjs';

// Served by GitHub Pages at https://mgl.github.io/Hearth/ (.github/workflows/docs.yml),
// or at the address that HEARTH_SITE names, such as https://hearth.example/.
// Pages takes the case of the repository's name into account.
const home = new URL(process.env.HEARTH_SITE || 'https://mgl.github.io/Hearth/');
const base = home.pathname.replace(/\/+$/, '');

export default defineConfig({
	site: home.origin,
	base: base || '/',
	// Named by the notes of a release (.github/workflows/release.yml)
	redirects: { '/guides/install': `${base}/start/install/` },
	markdown: { processor: satteri({ hastPlugins: [tableLabels] }) },
	integrations: [
		starlight({
			title: 'Hearth',
			description: "Your group’s place. Nobody else’s. End-to-end encrypted, no account, no identity check.",
			logo: { dark: './src/assets/hearth.svg', light: './src/assets/hearth-light.svg' },
			favicon: '/favicon.svg',
			head: [
				{ tag: 'meta', attrs: { property: 'og:image', content: `${home.origin}${base}/social.png` } },
				{ tag: 'meta', attrs: { name: 'twitter:image', content: `${home.origin}${base}/social.png` } },
			],
			social: [{ icon: 'github', label: 'GitHub', href: 'https://github.com/mgl/hearth' }],
			editLink: { baseUrl: 'https://github.com/mgl/hearth/edit/main/docs/' },
			lastUpdated: true,
			components: {
				Hero: './src/components/Hero.astro',
				SocialIcons: './src/components/SocialIcons.astro',
			},
			// Long commands wrap, so that they can be read on a phone
			expressiveCode: { defaultProps: { wrap: true, hangingIndent: 2 } },
			customCss: ['./src/styles/custom.css'],
			sidebar: [
				{
					label: 'Start here',
					items: [
						'start/why',
						'start/quick-start',
						'start/install',
						'start/relay',
					],
				},
				{
					label: 'Use Hearth',
					items: [
						'use/contacts',
						'use/messages',
						'use/groups',
						'use/bots',
						'use/calls',
						'use/status',
						'use/relays',
						'use/devices',
						'use/settings',
						'use/proxies',
					],
				},
				{
					label: 'Bots',
					items: [
						'bots/create',
						'bots/assistant',
						'bots/features',
						'bots/discord',
						'bots/run',
						'bots/protocol',
					],
				},
				{
					label: 'Run a relay',
					items: [
						'relay/deploy',
						'relay/configuration',
						'relay/operate',
						'relay/private',
						'relay/cluster',
						'relay/bucket',
						'relay/scale',
						'relay/browser',
					],
				},
				{
					label: 'Security',
					items: [
						'security/overview',
						'security/encryption',
						'security/metadata',
						'security/post-quantum',
						'security/proofs',
						'security/abuse',
						'security/limits',
					],
				},
				{
					label: 'How it works',
					collapsed: true,
					items: [
						'internals/architecture',
						'internals/protocol',
						'internals/devices',
						'internals/relay',
						'internals/voice',
						'internals/video',
						'internals/bad-networks',
						'internals/browser',
					],
				},
				{
					label: 'Contribute',
					collapsed: true,
					items: [
						'contribute/build',
						'contribute/testing',
						'contribute/benchmarks',
						'contribute/robustness',
					],
				},
			],
		}),
	],
});
