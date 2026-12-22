import { readFileSync, readdirSync } from 'node:fs';
import { join, relative, resolve } from 'node:path';
import { describe, expect, it } from 'vitest';

const app = resolve(import.meta.dirname, '..');
const ds = resolve(app, '../shop-design-system');

function files(dir: string): string[] {
  let entries;
  try {
    entries = readdirSync(dir, { withFileTypes: true });
  } catch {
    return [];
  }
  return entries.flatMap((entry) => {
    const path = join(dir, entry.name);
    return entry.isDirectory() ? files(path) : [path];
  });
}

const rules = {
  'raw colour': /(?<!&)#(?:[0-9a-f]{3,4}|[0-9a-f]{6}|[0-9a-f]{8})\b|\b(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch)\(/i,
  'arbitrary-value utility': new RegExp(
    [
      /[\w-]-\[[^\]\s]+\]/,
      /[\w-]-\(--[^)\s]+\)/,
      /\[[^\]\s]*[&@][^\]\s]*\]:/,
      /(?<![\w-])\[[\w-]+:[^\]\s]+\]/,
      /\w\/\[[^\]\s]+\]/,
      /\w\/\(--[^)\s]+\)/,
    ]
      .map((form) => form.source)
      .join('|'),
  ),
  'inline style': /\bstyle\s*=|\.style(?:\.[\w$]+|\[[^\]]+\])\s*\+?=(?!=)|\bstyle\.setProperty\s*\(/,
};
type Rule = keyof typeof rules;

const notes: Partial<Record<Rule, string>> = {
  'raw colour': 'a visible reference number is composed in code, not written as # and digits in a literal',
};

const appScope: Record<Rule, RegExp> = {
  'raw colour': /\.(tsx?|html|json|svg)$/,
  'arbitrary-value utility': /\.(tsx?|html)$/,
  'inline style': /\.(tsx?|html)$/,
};
const allRules = Object.keys(rules) as Rule[];

const broken = (line: string, checked: Rule[] = allRules): Rule[] => checked.filter((rule) => rules[rule].test(line));
const label = (rule: Rule): string => (notes[rule] ? `${rule} (${notes[rule]})` : rule);
const slash = (root: string, path: string) => relative(root, path).replaceAll('\\', '/');

function findings(root: string, paths: string[], checked: Rule[]): string[] {
  return paths.flatMap((path) =>
    readFileSync(path, 'utf8')
      .split('\n')
      .flatMap((line, at) => broken(line, checked).map((rule) => `${slash(root, path)}:${at + 1} ${label(rule)}`)),
  );
}

describe('scan rules', () => {
  const bad: [Rule, string][] = [
    ['raw colour', '<path fill="#FF5A1F" />'],
    ['raw colour', 'const ink = "#fff";'],
    ['raw colour', 'const ink = "#ffff";'],
    ['raw colour', 'const ink = "#0E0C0A80";'],
    ['raw colour', "const ink = 'rgb(0 0 0)';"],
    ['raw colour', "const ink = 'oklch(70% 0.1 40)';"],
    ['raw colour', '<p>Order #1024</p>'],
    ['arbitrary-value utility', '<div className="w-[13px]" />'],
    ['arbitrary-value utility', '<div className="data-[state=open]:flex" />'],
    ['arbitrary-value utility', '<div className="w-(--x)" />'],
    ['arbitrary-value utility', '<div className="[&>svg]:size-4" />'],
    ['arbitrary-value utility', '<div className="[padding:13px]" />'],
    ['arbitrary-value utility', '<div className="[color:red]" />'],
    ['arbitrary-value utility', '<div className="flex hover:[color:red]" />'],
    ['arbitrary-value utility', "const cls = cond ? '[--gap:3px]' : '';"],
    ['arbitrary-value utility', '<div className="bg-accent/[0.37]" />'],
    ['arbitrary-value utility', '<div className="bg-accent/(--alpha)" />'],
    ['inline style', '<div style={{ padding: 13 }} />'],
    ['inline style', '<div style="padding: 13px"></div>'],
    ['inline style', "element.style.padding = '13px';"],
    ['inline style', "element.style['padding'] = '13px';"],
    ['inline style', "element.style.cssText += 'padding: 13px';"],
    ['inline style', "element.style.setProperty('--gap', '13px');"],
    ['inline style', "style.setProperty('--gap', '13px');"],
  ];
  const good: string[] = [
    '<span>&#8226;</span>',
    '<span>&#x2022; &#169;</span>',
    '<p>Order {reference}</p>',
    '<div className="w-full bg-accent/50 text-muted data-open:flex" />',
    '<div className="shadow-2 hover:bg-raised md:p-6" />',
    'const first = items[0]; const pair = [a, b];',
    'const next = { ...state, [key]: value };',
    'type Index = { [key: string]: number };',
    "const slug = name.replace(/[a-z]+/g, '').split(/[\\s/]+/);",
    "const price = new Intl.NumberFormat('en', { style: 'currency', currency: 'EUR' });",
    'const colour = getComputedStyle(element).color;',
    "if (element.style.display === 'none') return;",
    '<div className="font-style" />',
  ];

  it.each(bad)('%s fires on %s', (rule, line) => {
    expect(broken(line)).toContain(rule);
  });

  it.each(good)('no rule fires on %s', (line) => {
    expect(broken(line)).toEqual([]);
  });

  it('a raw colour finding says how a reference number is written', () => {
    expect(label('raw colour')).toMatch(/^raw colour \(.*reference number.*composed in code/);
    expect(allRules.filter((rule) => rule !== 'raw colour').map(label)).toEqual(['arbitrary-value utility', 'inline style']);
  });

  it('the colour rule also reads JSON and SVG, the other rules read code', () => {
    const paths = ['index.html', 'src/app/App.tsx', 'src/cart.ts', 'src/seed/products.json', 'src/assets/mark.svg'];
    expect(paths.filter((path) => appScope['raw colour'].test(path))).toEqual(paths);
    for (const rule of ['arbitrary-value utility', 'inline style'] as const) {
      expect(paths.filter((path) => appScope[rule].test(path))).toEqual(paths.slice(0, 3));
    }
  });
});

describe('no one-off styles', () => {
  const appFiles = [join(app, 'index.html'), join(app, 'live.html'), ...files(join(app, 'src'))];

  it('the scan sees the app sources', () => {
    expect(appFiles.map((path) => slash(app, path))).toEqual(
      expect.arrayContaining(['index.html', 'src/app/App.tsx', 'src/main.tsx']),
    );
  });

  it('the app has no raw colour, arbitrary-value utility or inline style', () => {
    const found = allRules.flatMap((rule) =>
      findings(
        app,
        appFiles.filter((path) => appScope[rule].test(path)),
        [rule],
      ),
    );
    expect(found).toEqual([]);
  });

  it('the app has one stylesheet, src/styles.css, of three lines', () => {
    const sheets = [...files(join(app, 'src')), ...files(join(app, 'public'))].filter((path) => path.endsWith('.css'));
    expect(sheets.map((path) => slash(app, path))).toEqual(['src/styles.css']);
    const lines = readFileSync(join(app, 'src/styles.css'), 'utf8').trim().split(/\r?\n/);
    expect(lines).toEqual([
      '@import "tailwindcss";',
      '@import "../../shop-design-system/index.css";',
      '@source "../../shop-design-system/src";',
    ]);
  });

  it('the design system has no raw colour outside the token and skin JSON and the generated CSS', () => {
    const allowed = /^(tokens\.json|tokens\.css|theme\.generated\.css|skins\/[^/]+\.json|reference\/.*)$/;
    const scanned = files(ds).filter(
      (path) => /\.(tsx?|mjs|css|json|html|svg)$/.test(path) && !allowed.test(slash(ds, path)),
    );
    expect(scanned.map((path) => slash(ds, path))).toEqual(expect.arrayContaining(['theme.css', 'index.css']));
    expect(findings(ds, scanned, ['raw colour'])).toEqual([]);
  });
});
