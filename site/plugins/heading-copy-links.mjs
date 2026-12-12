// Rehype plugin: beside every heading of the pages of docs/, a # link to the section and a
// "copy link" button, so a section can be shared in one click (src/scripts/copy-link.js does
// the copying).
//
//   <div class="sl-heading-wrapper level-h2">
//     <h2 id="senhas">Senhas</h2>
//     <a class="sl-anchor-link" href="#senhas">(icon)<span class="sr-only">Seção intitulada “Senhas”</span></a>
//     <button type="button" class="dtui-copy-link" data-copy-link="#senhas" aria-label="...">(icons)</button>
//   </div>
//
// The wrapper and the # link are the markup of Starlight's own heading links, so its
// anchor-links.css lays them out. Starlight's plugin only handles pages under
// src/content/docs (ours are read from ../docs), it picks the language from that path too,
// and plugins added after it never run, so this one does the whole job. It needs the heading
// ids: put `rehypeHeadingIds` before it.
import path from 'node:path';
import { SKIP, visit } from 'unist-util-visit';

const LABELS = {
  en: {
    anchor: (title) => `Section titled “${title}”`,
    copy: (title) => `Copy link to section “${title}”`,
    tooltip: 'Copy link',
  },
  pt: {
    anchor: (title) => `Seção intitulada “${title}”`,
    copy: (title) => `Copiar link da seção “${title}”`,
    tooltip: 'Copiar link',
  },
};

const el = (tagName, properties, children = []) => ({ type: 'element', tagName, properties, children });
const svg = (properties, paths) =>
  el(
    'svg',
    { width: 16, height: 16, viewBox: '0 0 24 24', ariaHidden: 'true', ...properties },
    paths.map((d) => el('path', { d })),
  );

// Starlight's "link-alt" icon, the one of its own heading links.
const LINK_ICON = [
  'm12.11 15.39-3.88 3.88a2.52 2.52 0 0 1-3.5 0 2.47 2.47 0 0 1 0-3.5l3.88-3.88a1 1 0 1 0-1.42-1.42l-3.88 3.89a4.48 4.48 0 0 0 6.33 6.33l3.89-3.88a1 1 0 0 0-1.42-1.42m8.58-12.08a4.49 4.49 0 0 0-6.33 0l-3.89 3.88a1 1 0 1 0 1.42 1.42l3.88-3.88a2.52 2.52 0 0 1 3.5 0 2.47 2.47 0 0 1 0 3.5l-3.88 3.88a1 1 0 0 0 0 1.42 1 1 0 0 0 1.42 0l3.88-3.89a4.49 4.49 0 0 0 0-6.33M8.83 15.17a1 1 0 0 0 .71.29 1 1 0 0 0 .71-.29l4.92-4.92a1 1 0 1 0-1.42-1.42l-4.92 4.92a1 1 0 0 0 0 1.42',
];
// Two sheets (copy) and a tick (shown for a moment once copied).
const COPY_ICON = ['M9 9h11v11H9z', 'M5 15H4V4h11v1'];
const DONE_ICON = ['M20 6 9 17l-5-5'];
const STROKE = { fill: 'none', stroke: 'currentColor', strokeWidth: 2, strokeLinecap: 'round', strokeLinejoin: 'round' };

const text = (node) => (node.type === 'text' ? node.value : (node.children ?? []).map(text).join(''));

export default function headingCopyLinks({ docsDir }) {
  const docs = path.resolve(docsDir) + path.sep;
  const pt = path.join(docs, 'pt-BR') + path.sep;
  return (tree, file) => {
    const from = file?.path ?? file?.history?.[0];
    if (!from || !path.resolve(from).startsWith(docs)) return;
    const labels = path.resolve(from).startsWith(pt) ? LABELS.pt : LABELS.en;
    visit(tree, 'element', (node, index, parent) => {
      if (!/^h[1-6]$/.test(node.tagName) || typeof index !== 'number' || !parent) return;
      const id = node.properties?.id;
      if (typeof id !== 'string' || !id) return;
      const title = text(node).trim();
      parent.children[index] = el('div', { className: ['sl-heading-wrapper', `level-${node.tagName}`] }, [
        node,
        el('a', { className: ['sl-anchor-link'], href: `#${id}` }, [
          el('span', { ariaHidden: 'true', className: ['sl-anchor-icon'] }, [svg({ fill: 'currentColor' }, LINK_ICON)]),
          el('span', { className: ['sr-only'], dataPagefindIgnore: true }, [{ type: 'text', value: labels.anchor(title) }]),
        ]),
        el(
          'button',
          {
            type: 'button',
            className: ['dtui-copy-link'],
            dataCopyLink: `#${id}`,
            dataPagefindIgnore: true,
            ariaLabel: labels.copy(title),
            title: labels.tooltip,
          },
          // In a <span>, as the # link's icon, so both sit at the same height. One <svg> holds
          // both drawings, so showing the tick moves nothing.
          [
            el('span', { ariaHidden: 'true' }, [
              el('svg', { width: 16, height: 16, viewBox: '0 0 24 24', ...STROKE }, [
                el('g', { className: ['dtui-copy-icon'] }, COPY_ICON.map((d) => el('path', { d }))),
                el('g', { className: ['dtui-done-icon'] }, DONE_ICON.map((d) => el('path', { d }))),
              ]),
            ]),
          ],
        ),
      ]);
      return SKIP;
    });
  };
}
