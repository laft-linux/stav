import { defineConfig } from 'vitepress'

import { birch, stavLanguage, tar } from './syntax'

const repo = 'https://github.com/laft-linux/stav'

/** The docs of the latest release, which Cloudflare Pages builds from the `docs` branch. */
const releasedDocs = 'https://stav.qaidvoid.dev'

/** The docs of `main`, which describe changes that are not released yet. */
const unreleasedDocs = 'https://main.stav-9du.pages.dev'

/** The open release pull request, whose changelog lists what `main` adds. */
const unreleasedChanges = `${repo}/pulls?q=is%3Apr+is%3Aopen+label%3Arelease`

/** Whether this build is the docs of the latest release. */
const released = process.env.CF_PAGES_BRANCH === 'docs'

/**
 * Drops the lines of a Rust example that rustdoc hides: those that start
 * with `# ` or are a lone `#`. They give the doctests their context, and
 * `##` at the start of a line stands for a shown `#`.
 */
function hideRustLines(code: string): string {
  return code
    .split('\n')
    .filter((line) => !/^\s*#(\s|$)/.test(line))
    .map((line) => line.replace(/^(\s*)##/, '$1#'))
    .join('\n')
}

export default defineConfig({
  title: 'Stav',
  description:
    'A statically typed, eager and total configuration language with block syntax. Programs merge by priority and render to JSON, TOML or YAML.',
  lang: 'en-US',
  base: process.env.DOCS_BASE ?? '/',
  cleanUrls: true,
  lastUpdated: true,
  appearance: true,

  vite: {
    define: {
      __UNRELEASED__: JSON.stringify(released ? null : { released: releasedDocs, changes: unreleasedChanges }),
    },
  },

  head: [
    ['link', { rel: 'icon', type: 'image/svg+xml', href: `${process.env.DOCS_BASE ?? '/'}favicon.svg` }],
    ['meta', { name: 'theme-color', content: '#c9862b' }],
    ['meta', { property: 'og:type', content: 'website' }],
    ['meta', { property: 'og:title', content: 'Stav' }],
    [
      'meta',
      {
        property: 'og:description',
        content: 'Typed, total configuration. Checked before it runs, merged by priority, rendered to JSON, TOML or YAML.',
      },
    ],
  ],

  markdown: {
    languages: [stavLanguage],
    theme: { light: birch, dark: tar },
    config: (md) => {
      md.core.ruler.push('rust_hidden_lines', (state) => {
        for (const token of state.tokens) {
          if (token.type === 'fence' && /^rust\b/.test(token.info)) {
            token.info = 'rust'
            token.content = hideRustLines(token.content)
          }
        }
      })
    },
  },

  themeConfig: {
    logo: '/logo.svg',

    nav: [
      { text: 'Guide', link: '/guide/introduction', activeMatch: '/guide/' },
      { text: 'Reference', link: '/reference/lexical-structure', activeMatch: '/reference/' },
      { text: 'Examples', link: '/examples/application', activeMatch: '/examples/' },
      {
        text: released ? 'Released' : 'main',
        items: [
          released
            ? { text: 'Unreleased docs', link: unreleasedDocs }
            : { text: 'Released docs', link: releasedDocs },
          { text: 'Changelog', link: `${repo}/blob/main/CHANGELOG.md` },
          { text: 'stav on crates.io', link: 'https://crates.io/crates/stav' },
          { text: 'API documentation', link: 'https://docs.rs/stav' },
        ],
      },
    ],

    sidebar: {
      '/': [
        {
          text: 'Guide',
          items: [
            { text: 'What Stav is', link: '/guide/introduction' },
            { text: 'Installation', link: '/guide/installation' },
            { text: 'Editor setup', link: '/guide/editors' },
            { text: 'A first program', link: '/guide/first-program' },
            { text: 'A tour of the language', link: '/guide/tour' },
            { text: 'Structuring configuration', link: '/guide/structuring' },
            { text: 'Late-bound self', link: '/guide/self' },
            { text: 'Imports and modules', link: '/guide/modules' },
            { text: 'Packages', link: '/guide/packages' },
            { text: 'Moving a configuration', link: '/guide/moving-configuration' },
            { text: 'Moving to a new edition', link: '/guide/moving-editions' },
            { text: 'Embedding in Rust', link: '/guide/embedding' },
            { text: 'Two-phase hosts', link: '/guide/two-phase-hosts' },
            { text: 'Host interfaces', link: '/guide/host-interfaces' },
            { text: 'Requests as data', link: '/guide/effects' },
          ],
        },
        {
          text: 'Reference',
          items: [
            { text: 'Lexical structure', link: '/reference/lexical-structure' },
            { text: 'Editions', link: '/reference/editions' },
            { text: 'Types', link: '/reference/types' },
            { text: 'Expressions and statements', link: '/reference/expressions' },
            { text: 'Merging rules', link: '/reference/merging' },
            { text: 'Builtins', link: '/reference/builtins' },
            { text: 'Totality and limits', link: '/reference/totality' },
            { text: 'The stav command', link: '/reference/cli' },
            { text: 'Diagnostics', link: '/reference/diagnostics' },
            { text: 'Error codes', link: '/reference/error-codes' },
          ],
        },
        {
          text: 'Examples',
          items: [
            { text: 'Application configuration', link: '/examples/application' },
            { text: 'Compared with TOML', link: '/examples/compared-with-toml' },
          ],
        },
      ],
    },

    socialLinks: [{ icon: 'github', link: repo }],

    editLink: {
      pattern: `${repo}/edit/main/docs/:path`,
      text: 'Edit this page',
    },

    search: { provider: 'local' },

    outline: { level: [2, 3], label: 'On this page' },

    footer: {
      message: 'Released under the MIT or Apache 2.0 license, at your option.',
    },
  },
})
