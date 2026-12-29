// Copies offline rendering vendor assets (Mermaid/Pele, KaTeX, PDF, Media) into out/host/vendor.
import { copyFileSync, cpSync, mkdirSync, rmSync } from 'node:fs'
import path from 'node:path'

const ROOT = path.resolve(import.meta.dirname, '../..')
const OUT = path.join(ROOT, 'out/host')
const VENDOR = path.join(import.meta.dirname, 'src/vendor')
const VENDOR_OUT = path.join(OUT, 'vendor')

rmSync(OUT, { recursive: true, force: true })
mkdirSync(VENDOR_OUT, { recursive: true })

for (const page of ['render.html', 'pdf.html', 'media.html']) {
  copyFileSync(path.join(VENDOR, page), path.join(VENDOR_OUT, page))
}
copyFileSync(
  path.join(ROOT, 'node_modules/pele/dist/pele.global.js'),
  path.join(VENDOR_OUT, 'pele.global.js')
)
copyFileSync(
  path.join(ROOT, 'node_modules/katex/dist/katex.min.js'),
  path.join(VENDOR_OUT, 'katex.min.js')
)
copyFileSync(
  path.join(ROOT, 'node_modules/katex/dist/katex.min.css'),
  path.join(VENDOR_OUT, 'katex.min.css')
)
cpSync(path.join(ROOT, 'node_modules/katex/dist/fonts'), path.join(VENDOR_OUT, 'fonts'), {
  recursive: true,
  filter: (src) => !src.endsWith('.ttf') && !src.endsWith('.woff')
})
