import { build } from 'esbuild'
import { readFileSync, writeFileSync, readdirSync, copyFileSync } from 'node:fs'
import { dirname } from 'node:path'
import grammar from '../../docs/src/grammar.mjs'

writeFileSync('syntaxes/shiki.tmLanguage.json', JSON.stringify(grammar, null, 2) + '\n')
copyFileSync('../../LICENSE', 'LICENSE')
const result = await build({
  entryPoints: ['src/extension.cjs'],
  outfile: 'dist/extension.js',
  bundle: true, minify: true, metafile: true, platform: 'node', format: 'cjs', target: 'node18',
  external: ['vscode'],
})
const licenses = new Set()
for (const source of Object.keys(result.metafile.inputs)) {
  if (!source.startsWith('node_modules/')) continue
  let dir = dirname(source)
  while (dir !== '.') {
    const file = readdirSync(dir).find(name => /^licen[sc]e(?:\..*)?$/i.test(name))
    if (file) {
      licenses.add(dir + '\n' + readFileSync(dir + '/' + file, 'utf8'))
      break
    }
    dir = dirname(dir)
  }
}
writeFileSync('dist/ThirdPartyNotices.txt', [...licenses].sort().join('\n\n'))
