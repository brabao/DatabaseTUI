// Rehype plugin: rewrites the relative `.md` links of the pages in docs/ into site URLs, so
// the same Markdown works on GitHub and on the site.
//
//   docs/en/overview.md: guides/ssh-tunnels.md#setup -> <base>/en/guides/ssh-tunnels/#setup
//   docs/pt-BR/faq.md:   overview.md                 -> <base>/pt-br/overview/
//
// The path is lowercased because the content loader lowercases the page ids (pt-BR -> pt-br).
// A `.md` file outside docs/ (CONTRIBUTING.md, SECURITY.md...) has no page on the site, so its
// link points at the file in the repository on GitHub. Anything else (absolute URLs, `#anchor`,
// images, links in pages without a source path) is left alone.
import path from 'node:path';
import { visit } from 'unist-util-visit';

const REPO_BLOB = 'https://github.com/brabao/DatabaseTUI/blob/main';

export default function relMdLinks({ base, docsDir }) {
  const docs = path.resolve(docsDir);
  const repo = path.dirname(docs);
  return (tree, file) => {
    const from = file?.path ?? file?.history?.[0];
    if (!from) return;
    visit(tree, 'element', (node) => {
      const href = node.tagName === 'a' ? node.properties?.href : undefined;
      // Skip URLs with a scheme (https:, mailto:), protocol-relative and absolute paths, anchors.
      if (typeof href !== 'string' || /^([a-z][a-z0-9+.-]*:|\/|#)/i.test(href)) return;
      const cut = href.indexOf('#');
      const target = cut < 0 ? href : href.slice(0, cut);
      const hash = cut < 0 ? '' : href.slice(cut);
      if (!target.endsWith('.md')) return;
      const abs = path.resolve(path.dirname(from), target);
      const inDocs = path.relative(docs, abs);
      if (!inDocs.startsWith('..') && !path.isAbsolute(inDocs)) {
        const page = inDocs.slice(0, -'.md'.length).split(path.sep).join('/').toLowerCase();
        node.properties.href = `${base}/${page}/${hash}`;
        return;
      }
      const inRepo = path.relative(repo, abs);
      if (inRepo.startsWith('..') || path.isAbsolute(inRepo)) return;
      node.properties.href = `${REPO_BLOB}/${inRepo.split(path.sep).join('/')}${hash}`;
    });
  };
}
