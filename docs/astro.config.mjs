import { defineConfig } from 'astro/config'
import starlight from '@astrojs/starlight'
import shiki from './src/grammar.mjs'

export default defineConfig({
  site: 'https://ks250206.github.io',
  base: process.env.SHIKI_BASE || '/',
  trailingSlash: 'always',
  // The worker is loaded on demand. Discover WASI before the first run
  // so Vite's optimizer doesn't reload the page and discard user edits.
  vite: { optimizeDeps: { include: ['@bjorn3/browser_wasi_shim'] } },
  integrations: [
    starlight({
      title: 'Shiki',
      description: 'プログラミング言語 Shiki（式）の公式日本語ガイド',
      defaultLocale: 'root',
      locales: { root: { label: '日本語', lang: 'ja' } },
      favicon: '/mark.svg',
      logo: { src: './public/mark.svg', alt: '' },
      social: [{ icon: 'github', label: 'GitHub', href: 'https://github.com/ks250206/shiki-lang' }],
      customCss: ['./src/styles/theme.css'],
      expressiveCode: { shiki: { langs: [shiki] } },
      sidebar: [
        {label: 'はじめに', items: ['guide/why', 'guide/start', 'guide/rc', 'playground', 'guide/notebook', 'guide/tools', 'guide/cli-tools', 'guide/development', 'guide/lsp', 'guide/build', 'guide/assist']},
        {label: '基本文法', items: ['guide/values', 'guide/text', 'guide/basics-formatting', 'guide/standard', 'guide/expressions', 'guide/functions', 'guide/generator', 'guide/comptime', 'guide/effects', 'guide/host-effects', 'guide/data', 'guide/match', 'guide/errors', 'guide/contracts', 'guide/checked-records', 'guide/bitfields', 'guide/typestate', 'guide/proof', 'guide/kernel', 'guide/strict', 'guide/proof-terms']},
        {label: '非同期処理と入出力', items: ['guide/async', 'guide/serial', 'guide/concurrency', 'guide/http-server', 'guide/web-apps', 'guide/websocket', 'guide/email', 'guide/http3', 'guide/webrtc', 'guide/transfer', 'guide/gc', 'guide/files', 'guide/system', 'guide/crypto', 'guide/data-exchange', 'guide/database', 'guide/eventstore', 'guide/formats', 'guide/daylight', 'guide/localization']},
        {label: '科学計算', items: ['guide/science', 'guide/bigfloat', 'guide/timeseries', 'guide/linear', 'guide/pde', 'guide/autodiff', 'guide/tensor-grad', 'guide/neural', 'guide/gpu-inference', 'guide/ai-services', 'guide/rag', 'guide/data-science', 'guide/numerics', 'guide/gaussian-process', 'guide/classification', 'guide/images', 'guide/plot', 'guide/complex', 'guide/fft', 'guide/audio', 'guide/scientific-formats', 'guide/eis', 'guide/xps', 'guide/crystal']},
        {label: '関数・コレクション・モジュール', items: ['next/functions', 'next/generic-data', 'next/arrays', 'next/iterator-search', 'next/collections', 'next/modules', 'next/traits', 'guide/type-system', 'next/packages']},
        {label: '他言語との連携', items: ['guide/javascript', 'guide/interop', 'guide/wit', 'guide/csharp']},
        {label: '配布と性能', items: ['guide/distribution', 'guide/profile', 'guide/no-alloc']},
        {label: 'リファレンス', items: ['reference/std', 'reference/http', 'reference/effects', 'reference/syntax', 'reference/cli', 'reference/compatibility', 'reference/status', 'reference/roadmap']},
      ],
    }),
  ],
})
