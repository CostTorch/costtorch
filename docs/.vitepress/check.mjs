// Check the emitted site, including navigation, fragments and image references
// that Markdown-only link checking misses. Never make external requests.
import { readFileSync, readdirSync } from 'node:fs'
import { posix } from 'node:path'
import { parse } from 'parse5'

const root = new URL('./dist/', import.meta.url)
const files = new Set(readdirSync(root, { recursive: true }).map(name => '/' + name.replaceAll('\\', '/')))
const ids = new Map()
const links = []
const origin = 'https://docs.costtorch.dev'

for (const path of files) {
  if (!path.endsWith('.html')) continue
  const html = readFileSync(new URL(path.slice(1), root), 'utf8')
  const text = []
  const anchors = new Set()
  ids.set(path, anchors)
  function visit(node) {
    if (['script', 'style'].includes(node.tagName)) return
    if (node.nodeName === '#text') text.push(node.value)
    for (const { name, value } of node.attrs || []) {
      if (name === 'id') anchors.add(value)
      if (name === 'href' || name === 'src') links.push([path, value])
    }
    node.childNodes?.forEach(visit)
  }
  visit(parse(html))
  const visible = text.join(' ')
  if (visible.includes('FOCUS') && (
    !visible.includes('FOCUS™ is a trademark of Joint Development Foundation Projects, LLC.') ||
    !visible.slice(visible.indexOf('FOCUS')).startsWith('FOCUS™')
  )) {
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
