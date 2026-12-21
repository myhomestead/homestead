import { readdir, readFile, mkdir, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { join } from 'node:path';

const root = fileURLToPath(new URL('../../docs/', import.meta.url));
const output = fileURLToPath(new URL('../src/content/docs/docs/', import.meta.url));
await mkdir(output, { recursive: true });
for (const name of await readdir(root)) {
  if (!name.endsWith('.md')) continue;
  let content = await readFile(join(root, name), 'utf8');
  content = content.replace(/\]\((?:\.\/)?([a-z0-9-]+)\.md(#[^)]*)?\)/g, (_, slug, anchor = '') => `](/docs/${slug}/${anchor})`);
  content = content.replace(/\]\(\.\.\/([^)]*)\)/g, (_, path) => `](https://github.com/myhomestead/homestead/blob/HEAD/${path})`);
  const title = content.match(/^#\s+(.+)$/m)?.[1] ?? name.replace(/\.md$/, '');
  await writeFile(join(output, name), `---\ntitle: ${JSON.stringify(title)}\n---\n\n${content.replace(/^#\s+.+\n/, '')}`);
}
