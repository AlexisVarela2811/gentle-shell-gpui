// Asks the user before a tool runs, in a Gentle Shell that `run_agent` started:
// by itself it asks almost nothing there. Its dialogs reach the session's tab.
// What a tool runs through another (codemode's scripts) comes here one by one.
import { lstatSync, realpathSync } from 'node:fs';
import { basename, dirname, isAbsolute, join, relative, resolve, sep } from 'node:path';

// The only tools that don't ask: they read files, or only reach other tools,
// which ask by themselves. Any other does, also one nobody knows.
const FREE = new Set(['read', 'grep', 'find', 'ls', 'codemode', 'tool_search']);
const EDITS = new Set(['edit', 'write']);
// Git, Gentle Shell, Claude and Antigravity run what is written here: a change
// is a command.
const RUN_BY_OTHERS = new Set(['.git', '.pi', '.claude', '.agents', '.agent', '_agents', '_agent']);
const ALLOW = 'Allow once';
const LONGEST = 4000;

/** Whether `path`, as a tool takes it, is in the folder `cwd`, links followed. */
function inside(path, cwd) {
  // Pi reads these another way; a leading @, only some versions.
  if (typeof path !== 'string' || /^\s*([~@]|file:)/i.test(path)) return false;
  const missing = [];
  let there = resolve(cwd, path);
  while (!lstatSync(there, { throwIfNoEntry: false })) {
    if (dirname(there) === there) return false;
    missing.unshift(basename(there));
    there = dirname(there);
  }
  // Fails with a link to nothing, which could be made anywhere.
  const rest = relative(realpathSync.native(cwd), join(realpathSync.native(there), ...missing));
  const names = rest.split(sep);
  return rest !== '' && !isAbsolute(rest) && names[0] !== '..'
    && !names.some((name) => RUN_BY_OTHERS.has(name.toLowerCase()));
}

function goesOn(edits, { toolName, input }, cwd) {
  try {
    return FREE.has(toolName) || (edits && EDITS.has(toolName) && inside(input.path, cwd));
  } catch {
    return false;
  }
}

function title({ toolName, input }) {
  const about = EDITS.has(toolName) ? input?.path : input?.command;
  const text = typeof about === 'string' ? about : JSON.stringify(input) ?? '';
  const more = text.length - LONGEST;
  return `Allow ${toolName}? ${more > 0 ? `${text.slice(0, LONGEST)}… (${more} more characters)` : text}`;
}

export default function asks(pi) {
  // Anything but this one asks for everything.
  const edits = process.env.GENTLE_SHELL_CHILD_MODE === 'yolo';
  pi.on('tool_call', async (event, ctx) => {
    if (goesOn(edits, event, ctx.cwd)) return undefined;
    let answer;
    try {
      answer = await ctx.ui.select(title(event), [ALLOW, 'Deny']);
    } catch {
      // Nobody could be asked.
    }
    if (answer === ALLOW) return undefined;
    return { block: true, reason: `The user didn't allow ${event.toolName}. Don't try the same another way.` };
  });
}
