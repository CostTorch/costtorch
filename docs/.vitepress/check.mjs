// Check the emitted site, including navigation, fragments and image references
// that Markdown-only link checking misses. Never make external requests.
import { readFileSync, readdirSync } from 'node:fs'
import { posix } from 'node:path'
import { parse } from 'parse5'

const root = new URL('./dist/', import.meta.url)
const files = new Set(readdirSync(root, { recursive: true }).map(name => '/' + name.replaceAll('\\', '/')))
const ids = new Map()
const links = []
// Check the article independently: a marked name in the global sidebar
// must not hide unmarked first use in the content. Skip code and filenames.
const marks = ['FOCUS™', 'FinOps Foundation™', 'CloudNativePG™', 'Kubernetes®',
  'Linux®', 'Docker®', 'PostgreSQL®', 'OpenTelemetry®', 'Node.js®']
const origin = 'https://docs.costtorch.dev'

for (const path of files) {
  if (!path.endsWith('.html')) continue
  const html = readFileSync(new URL(path.slice(1), root), 'utf8')
  const text = []
  const article = []
  const anchors = new Set()
  ids.set(path, anchors)
  function visit(node, prose = false) {
    if (['script', 'style'].includes(node.tagName)) return
    if (node.tagName === 'main' || node.attrs?.some(a => a.name === 'id' && a.value === 'VPContent')) prose = true
    if (['code', 'pre', 'nav', 'aside', 'footer'].includes(node.tagName)) prose = false
    if (node.nodeName === '#text') {
      text.push(node.value)
      if (prose) article.push(node.value)
    }
    for (const { name, value } of node.attrs || []) {
      if (name === 'id') anchors.add(value)
      if (name === 'href' || name === 'src') links.push([path, value])
    }
    node.childNodes?.forEach(child => visit(child, prose))
  }
  visit(parse(html))
  const visible = text.join(' ')
  const prose = article.join(' ')
  for (const mark of marks) {
    const name = mark.slice(0, -1).replace('.', '\\.')
    const first = prose.match(new RegExp('\\b' + name + '\\b[®™]?'))
    if (first && first[0] !== mark) throw Error(`Expected ${mark} on first use: ${path}`)
  }
  if (visible.includes('FOCUS') && !visible.includes('FOCUS™ is a trademark of Joint Development Foundation Projects, LLC.')) {
    throw Error('Missing trademark notice: ' + path)
  }
}
const errors = new Set()
for (const [source, link] of links) {
  const url = new URL(link, origin + source)
  if (url.origin !== origin) continue
  const path = decodeURIComponent(url.pathname)
  const file = path.endsWith('/') ? posix.join(path, 'index.html') : path
  const id = decodeURIComponent(url.hash.slice(1))
  if (!files.has(file) || (id && !ids.get(file)?.has(id))) {
    errors.add(source + ' → ' + link)
  }
}
if (errors.size) throw Error([...errors].join('\n'))
console.log(`Checked ${ids.size} pages and ${links.length} links and assets.`)
