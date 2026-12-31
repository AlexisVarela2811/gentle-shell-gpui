// How Node loads the extensions (main.mjs registers these hooks).
import { readFile } from 'node:fs/promises';
import { stripTypeScriptTypes } from 'node:module';
import { fileURLToPath } from 'node:url';

let given;
/** `own`: the URLs whose packages come from gentle-pi; `anchor`: gentle-pi's package.json. */
export const initialize = (data) => { given = data; };

export function resolve(specifier, context, next) {
  const bare = !/^(\.|\/|[a-z]+:)/.test(specifier);
  return next(specifier, bare && given.own.includes(context.parentURL) ? { ...context, parentURL: given.anchor } : context);
}

// Node strips types by itself, but never under node_modules, where gentle-pi is.
export async function load(url, context, next) {
  if (!url.endsWith('.ts')) return next(url, context);
  const source = stripTypeScriptTypes(await readFile(fileURLToPath(url), 'utf8'));
  return { format: 'module', shortCircuit: true, source };
}
