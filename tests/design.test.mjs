import assert from 'node:assert/strict';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { test } from 'node:test';

// The variant definition lives in a module script of the component; it is extracted so the
// same code runs against the installed tailwind-variants in node.
const root = new URL('../', import.meta.url);
mkdirSync(new URL('.svelte-kit/tmp/', root), { recursive: true });
const source = readFileSync(new URL('src/lib/components/ui/button/button.svelte', root), 'utf8');
const module = source.match(/<script lang="ts" module>([\s\S]*?)<\/script>/)[1]
  .replace('import { cn, type WithElementRef } from "$lib/utils.js";', '');
const variantsUrl = new URL('.svelte-kit/tmp/button-variants.ts', root);
writeFileSync(variantsUrl, module);
const { buttonVariants } = await import(`${variantsUrl.href}?v=${Date.now()}`);

test('button variants compose and later classes win over earlier ones', () => {
  const plain = buttonVariants();
  assert.match(plain, /\bbg-primary\b/);
  assert.match(plain, /\bh-9\b/);
  assert.doesNotMatch(plain, /\bborder-border\b/);
  const outline = buttonVariants({ variant: 'outline', size: 'sm' });
  assert.match(outline, /\bborder-border\b/);
  assert.match(outline, /\bh-8\b/);
  // A size given at the call site replaces the preset instead of fighting with it.
  const custom = buttonVariants({ variant: 'outline', class: 'h-auto px-3 py-2' });
  assert.match(custom, /\bh-auto\b/);
  assert.match(custom, /\bpx-3\b/);
  assert.doesNotMatch(custom, /\bh-9\b|\bpx-2\.5\b/);
  assert.ok(custom.trim().split(/\s+/).includes('py-2'));
});

test('a variant never mixes in classes of another variant', () => {
  const ghost = buttonVariants({ variant: 'ghost' });
  assert.match(ghost, /hover:bg-muted/);
  assert.doesNotMatch(ghost, /bg-primary\b|border-border/);
  const sizes = ['xs', 'sm', 'default', 'lg'].map(size => buttonVariants({ size }).match(/\bh-\d+\b/g));
  assert.deepEqual(sizes.map(found => found[0]), ['h-6', 'h-8', 'h-9', 'h-10']);
});
