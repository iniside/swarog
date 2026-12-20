import { spawnSync } from 'node:child_process';
import { cpSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { describe, expect, it } from 'vitest';

interface Token {
  name: string;
  value: string | Record<string, string>;
  usage?: string;
}
type Source = Record<string, unknown>;

const ds = resolve(import.meta.dirname, '../../shop-design-system');
const readJson = (path: string): Source => JSON.parse(readFileSync(path, 'utf8'));
const tokensOf = (source: Source): Token[] =>
  Object.values(source).flatMap((body) => ((body as { tokens?: Token[] } | null)?.tokens ?? []));

const skinFiles = readdirSync(join(ds, 'skins')).filter((file) => file.endsWith('.json'));
const skins = skinFiles.map((file) => readJson(join(ds, 'skins', file)));

function luminance(hex: string): number {
  const [r, g, b] = [1, 3, 5]
    .map((at) => parseInt(hex.slice(at, at + 2), 16) / 255)
    .map((c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4));
  return 0.2126 * r! + 0.7152 * g! + 0.0722 * b!;
}

function contrast(a: string, b: string): number {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi! + 0.05) / (lo! + 0.05);
}

const textRoles = ['text', 'muted', 'accent', 'success', 'warning', 'danger', 'info'];
const surfaceRoles = ['ground', 'surface', 'raised'];
const AA = 4.5;
const tokenVariable = /--ds-/;

describe('skin contrast', () => {
  const cases = skins.flatMap((skin) =>
    (skin.modes as string[]).map((mode) => ({ skin: skin.id as string, mode, tokens: tokensOf(skin) })),
  );

  it('covers Forge dark and light', () => {
    expect(cases.map(({ skin, mode }) => `${skin}/${mode}`)).toEqual(
      expect.arrayContaining(['forge/dark', 'forge/light']),
    );
  });

  it.each(cases)('$skin $mode: every text role reaches WCAG AA on every surface', ({ mode, tokens }) => {
    const color = (role: string): string => {
      const token = tokens.find((t) => t.name === `ds-color-${role}`);
      const value = (token?.value as Record<string, string> | undefined)?.[mode];
      expect(value, `ds-color-${role} in ${mode}`).toMatch(/^#[0-9a-f]{6}$/i);
      return value!;
    };
    const pairs = [
      ...textRoles.flatMap((text) => surfaceRoles.map((surface) => [text, surface] as const)),
      ['on-accent', 'accent'] as const,
    ];
    const failing = pairs
      .map(([text, surface]) => ({ pair: `${text} on ${surface}`, ratio: contrast(color(text), color(surface)) }))
      .filter(({ ratio }) => ratio < AA);
    expect(failing).toEqual([]);
  });
});

describe('token files', () => {
  it('give every token a usage line', () => {
    const all = [readJson(join(ds, 'tokens.json')), ...skins].flatMap(tokensOf);
    expect(all.length).toBeGreaterThan(0);
    expect(all.filter((token) => !token.usage?.trim()).map((token) => token.name)).toEqual([]);
  });

  it('give every elevation a shadow value, never the keyword none', () => {
    const elevation = (readJson(join(ds, 'tokens.json')).elevation as { tokens: Token[] }).tokens;
    expect(elevation.map((token) => token.name)).toContain('ds-elevation-1');
    expect(elevation.filter((token) => /\bnone\b/i.test(String(token.value))).map((token) => token.name)).toEqual([]);
  });
});

const generated = ['tokens.css', 'theme.generated.css'];

describe('generated CSS', () => {
  const check = (dir: string) => spawnSync(process.execPath, [join(dir, 'build-tokens-css.mjs'), '--check']);
  const build = (dir: string) => spawnSync(process.execPath, [join(dir, 'build-tokens-css.mjs')]);

  function inCopy(run: (copy: string) => void) {
    const copy = mkdtempSync(join(tmpdir(), 'kovan-tokens-'));
    try {
      for (const entry of ['build-tokens-css.mjs', 'tokens.json', ...generated, 'skins']) {
        cpSync(join(ds, entry), join(copy, entry), { recursive: true });
      }
      run(copy);
    } finally {
      rmSync(copy, { recursive: true, force: true });
    }
  }

  it('is in sync with tokens.json and the skins', () => {
    const run = check(ds);
    expect(run.stderr.toString()).toBe('');
    expect(run.status).toBe(0);
  });

  it.each(generated)('--check exits non-zero when only %s is stale, and names it', (file) => {
    inCopy((copy) => {
      expect(check(copy).status).toBe(0);
      writeFileSync(join(copy, file), readFileSync(join(copy, file), 'utf8') + '\n');
      const run = check(copy);
      expect(run.status).toBe(1);
      expect(run.stderr.toString()).toMatch(new RegExp(`^${file.replaceAll('.', '\\.')} stale`));
    });
  });

  it('a new token gets its utility or mapping from the build alone, and a token no rule covers fails the build', () => {
    inCopy((copy) => {
      const tokens = readJson(join(copy, 'tokens.json'));
      const add = (family: string, token: Token) => (tokens[family] as { tokens: Token[] }).tokens.push(token);
      add('z', { name: 'ds-z-banner', value: '250', usage: 'x' });
      add('duration', { name: 'ds-duration-glacial', value: '3000ms', usage: 'x' });
      add('transition', { name: 'ds-transition-thaw', value: '{ds-duration-glacial} {ds-ease-cool}', usage: 'x' });
      add('elevation', { name: 'ds-elevation-4', value: '0 0 1px currentColor', usage: 'x' });
      add('breakpoint', { name: 'ds-breakpoint-3xl', value: '120rem', usage: 'x' });
      add('type', { name: 'ds-type-micro', value: { size: '0.625rem', line: '1.2' }, usage: 'x' });
      writeFileSync(join(copy, 'tokens.json'), JSON.stringify(tokens));
      expect(check(copy).status).toBe(1);
      expect(build(copy).status).toBe(0);
      const theme = readFileSync(join(copy, 'theme.generated.css'), 'utf8');
      for (const expected of [
        '@utility z-banner {\n  z-index: var(--ds-z-banner);\n}',
        '@utility duration-glacial {\n  transition-duration: var(--ds-duration-glacial);\n}',
        '@utility motion-thaw {\n  transition-duration: var(--ds-duration-glacial);\n  transition-timing-function: var(--ds-ease-cool);\n}',
        '  --shadow-4: var(--ds-elevation-4);',
        '  --breakpoint-3xl: 120rem;',
        '@utility type-micro {\n  font-size: var(--ds-type-micro-size);\n  line-height: var(--ds-type-micro-line);\n}',
      ]) {
        expect(theme).toContain(expected);
      }

      tokens.opacity = { tokens: [{ name: 'ds-opacity-scrim', value: '0.6', usage: 'x' }] };
      writeFileSync(join(copy, 'tokens.json'), JSON.stringify(tokens));
      const run = build(copy);
      expect(run.status).not.toBe(0);
      expect(run.stderr.toString()).toContain('no theme rule for token ds-opacity-scrim');
    });
  });

  it('the build fails on a skin whose token set differs from the default skin, naming skin, mode and tokens', () => {
    inCopy((copy) => {
      const paper = readJson(join(ds, 'skins', 'forge.json'));
      paper.id = 'paper';
      const paperPath = join(copy, 'skins', 'paper.json');
      writeFileSync(paperPath, JSON.stringify(paper));
      expect(build(copy).status).toBe(0);

      const colors = (paper.color as { tokens: Token[] }).tokens;
      const named = (name: string) => colors.find((token) => token.name === name)!;
      colors.splice(colors.indexOf(named('ds-color-muted')), 1);
      named('ds-color-line').name = 'ds-color-lien';
      delete (named('ds-color-text').value as Record<string, string>).light;
      writeFileSync(paperPath, JSON.stringify(paper));

      for (const run of [build(copy), check(copy)]) {
        const lines = run.stderr.toString().split(/\r?\n/);
        expect(run.status).not.toBe(0);
        expect(lines).toContain('skin paper, mode dark: missing ds-color-line, ds-color-muted; unknown ds-color-lien');
        expect(lines).toContain(
          'skin paper, mode light: missing ds-color-line, ds-color-text, ds-color-muted; unknown ds-color-lien',
        );
        expect(lines.filter((line) => line.startsWith('skin forge'))).toEqual([]);
      }
    });
  });

  it('--check exits non-zero when a source changed without a rebuild', () => {
    inCopy((copy) => {
      expect(check(copy).status).toBe(0);

      const tokens = readJson(join(copy, 'tokens.json'));
      (tokens.spacing as { tokens: Token[] }).tokens[0]!.value = '0.3rem';
      writeFileSync(join(copy, 'tokens.json'), JSON.stringify(tokens));
      expect(check(copy).status).toBe(1);

      expect(build(copy).status).toBe(0);
      expect(check(copy).status).toBe(0);
      expect(readFileSync(join(copy, 'tokens.css'), 'utf8')).toContain('--ds-space-1: 0.3rem;');

      const skinPath = join(copy, 'skins', 'forge.json');
      writeFileSync(skinPath, readFileSync(skinPath, 'utf8').replace('#FF5A1F', '#FF5A20'));
      expect(check(copy).status).toBe(1);
    });
  });

  it('declares Forge dark on :root, then one block per skin and mode', () => {
    const css = readFileSync(join(ds, 'tokens.css'), 'utf8');
    expect(css).toContain(':root, [data-skin="forge"][data-mode="dark"] {');
    for (const skin of skins) {
      for (const mode of skin.modes as string[]) {
        expect(css).toContain(`[data-skin="${skin.id}"][data-mode="${mode}"] {`);
      }
    }
  });
});

describe('the theme', () => {
  const theme = readFileSync(join(ds, 'theme.generated.css'), 'utf8');
  const tokensCss = readFileSync(join(ds, 'tokens.css'), 'utf8');
  const defaultSkin = skins.find((skin) => skin.id === readJson(join(ds, 'tokens.json')).defaultSkin)!;
  const all = [readJson(join(ds, 'tokens.json')), defaultSkin].flatMap(tokensOf);

  const reach = (token: Token, css: string): boolean => {
    const name = token.name;
    const key = name.replace(/^ds-[a-z]+-/, '');
    return (
      css.includes(`var(--${name})`) ||
      (typeof token.value !== 'string' &&
        Object.keys(token.value).every((part) => css.includes(`var(--${name}-${part})`))) ||
      (name.startsWith('ds-breakpoint-') && css.includes(`  --breakpoint-${key}: ${token.value};`)) ||
      (name.startsWith('ds-transition-') &&
        new RegExp(`@utility motion-${key} \\{\\n  transition-duration: [^\\n]+\\n  transition-timing-function: `).test(css))
    );
  };

  it('reaches every token of tokens.json and the default skin through a mapping or a utility', () => {
    expect(all.length).toBeGreaterThan(60);
    expect(all.filter((token) => !reach(token, theme)).map((token) => token.name)).toEqual([]);
  });

  it('a token with neither a mapping nor a utility is reported as unreachable', () => {
    const without = (pattern: RegExp) => theme.replace(pattern, '');
    const lost = (css: string) => all.filter((token) => !reach(token, css)).map((token) => token.name);
    expect(lost(without(/^  --color-muted: .*\n/m))).toEqual(['ds-color-muted']);
    expect(lost(without(/^  --breakpoint-lg: .*\n/m))).toEqual(['ds-breakpoint-lg']);
    expect(lost(without(/^@utility motion-heat \{\n(?:  .*\n)*\}\n/m))).toEqual(['ds-transition-heat']);
    expect(lost(without(/^  line-height: var\(--ds-type-title-line\);\n/m))).toEqual(['ds-type-title']);
    expect(lost(without(/^@utility (?:border|border-[tblr]|outline|outline-offset)-strong \{\n(?:  .*\n)*\}\n/gm))).toEqual([
      'ds-border-strong',
    ]);
  });

  it('reads only variables that tokens.css declares', () => {
    const declared = new Set([...tokensCss.matchAll(/^\s*(--ds-[a-z0-9-]+):/gm)].map((m) => m[1]));
    const used = [...new Set([...theme.matchAll(/var\((--ds-[a-z0-9-]+)\)/g)].map((m) => m[1]))];
    expect(used.length).toBeGreaterThan(0);
    expect(used.filter((name) => !declared.has(name))).toEqual([]);
  });

  it('no hand-written stylesheet of the design system names a token variable', () => {
    const sheets = readdirSync(ds, { recursive: true, encoding: 'utf8' })
      .map((path) => path.replaceAll('\\', '/'))
      .filter((path) => path.endsWith('.css') && !generated.includes(path) && !path.startsWith('reference/'));
    expect(sheets).toEqual(expect.arrayContaining(['index.css', 'theme.css']));
    const naming = sheets.flatMap((path) =>
      readFileSync(join(ds, path), 'utf8')
        .split('\n')
        .flatMap((line, at) => (tokenVariable.test(line) ? [`${path}:${at + 1}`] : [])),
    );
    expect(naming).toEqual([]);
  });

  it('the token-variable check fires on a declaration, a read and a utility body', () => {
    for (const line of ['  --ds-space-1: 4px;', '  color: var(--ds-color-text);', '  --radius-sm: var( --ds-radius-sm );']) {
      expect(tokenVariable.test(line), line).toBe(true);
    }
    for (const line of ['  @apply bg-ground text-text type-body;', '  --text-*: initial;', '@import "./tokens.css";']) {
      expect(tokenVariable.test(line), line).toBe(false);
    }
  });
});
