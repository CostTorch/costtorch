import { defineConfig } from 'vitepress'
import { statSync } from 'node:fs'
import { resolve } from 'node:path'

const repo = 'https://github.com/CostTorch/costtorch'
const group = (text: string, pages: Record<string, string>) => ({
  text,
  items: Object.entries(pages).map(([link, text]) => ({ text, link: '/' + link })),
})

export default defineConfig({
  title: 'CostTorch Docs',
  description: 'Explore, operate and verify your self-hosted cloud cost explorer.',
  lang: 'en-US',
  head: [['link', { rel: 'icon', href: '/mark.svg' }]],
  useWebFonts: false,
  sitemap: { hostname: 'https://docs.costtorch.dev' },
  // Tutorials point to the reader’s own development servers.
  ignoreDeadLinks: 'localhostLinks',
  markdown: {
    config(md) {
      // Keep relative links usable on GitHub. Only repository files outside
      // docs/ need translating; VitePress checks internal page links itself.
      const normalize = md.normalizeLink
      md.normalizeLink = href => {
        if (href.startsWith('../public/')) return normalize(href.replace('../public/', '/'))
        if (!href.startsWith('../../') && !/^\.\.\/(LICENSE|THIRD_PARTY\.md|specifications\/|frontend\/)/.test(href)) return normalize(href)
        const path = href.replace(/^(\.\.\/)+/, '')
        const file = resolve(import.meta.dirname, '../..', path.split('#')[0])
        const kind = statSync(file).isDirectory() ? 'tree' : 'blob'
        return normalize(`${repo}/${kind}/main/${path}`)
      }
    },
  },
  themeConfig: {
    logo: '/mark.svg',
    search: { provider: 'local' },
    nav: [
      { text: 'Guides', link: '/getting-started/quick-start' },
      { text: 'Reference', link: '/reference/api' },
      { text: 'Glossary', link: '/glossary' },
      { text: 'CostTorch', link: 'https://costtorch.dev/' },
    ],
    socialLinks: [{ icon: 'github', link: repo, ariaLabel: 'CostTorch on GitHub' }],
    editLink: { pattern: repo + '/edit/main/docs/:path' },
    sidebar: [
      group('Tutorials', {
        'getting-started/quick-start': 'Run the sample',
        'getting-started/explore': 'Explore your first bill',
      }),
      group('How-to guides', {
        'getting-started/import': 'Import your own data',
        'how-to/dimensions': 'Define a grouping',
        'how-to/allocate-shared-costs': 'Allocate shared costs',
        'how-to/audit-calculations': 'Audit a calculation',
        'operations/deploy': 'Deploy and upgrade',
        'how-to/sso-and-scim': 'Connect SSO and SCIM',
        'operations/troubleshooting': 'Monitor and troubleshoot',
        'how-to/development': 'Set up development',
        'how-to/release': 'Publish a release',
      }),
      group('Reference', {
        glossary: 'Glossary',
        'reference/currency-safety': 'Currency rules',
        'reference/dependency-advisory-exceptions': 'Advisory exceptions',
        notices: 'Licenses and trademarks',
        'reference/cli': 'Command line',
        'reference/api': 'REST API and queries',
        'reference/routes': 'API routes',
        'reference/configuration': 'Configuration',
        'reference/settings': 'TOML keys',
        'reference/ingestion-and-s3': 'Ingestion and S3',
        'reference/focus-validation': 'FOCUS™ support and validation',
      }),
      group('Explanation', {
        'concepts/data-model': 'FOCUS™ data model',
        'concepts/metrics': 'Costs, quantities and periods',
        'explanation/auditing': 'How totals are calculated',
        'contributing/architecture': 'Architecture and trust',
      }),
    ],
    footer: {
      message: 'FOCUS™ is a trademark of Joint Development Foundation Projects, LLC.',
      copyright: '<a href="/notices.html">Licenses and trademarks</a> · Independent project, not endorsed or certified.',
    },
  },
})
