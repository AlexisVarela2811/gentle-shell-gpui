// Asks the user before a tool runs, in a Gentle Shell that `run_agent` started:
// by itself it asks almost nothing there. Its dialogs reach the session's tab.
// What a tool runs through another (codemode's scripts) comes here one by one.
// An extension of the user's own can still change a command after the yes: Pi
// lets each one change what the tool gets, and those are the user's to trust.
import { lstatSync, realpathSync } from 'node:fs';
import { basename, dirname, isAbsolute, join, relative, resolve, sep } from 'node:path';

// The only tools that don't ask: they read files, or only reach other tools,
// which ask by themselves. Any other does, also one nobody knows.
const FREE = new Set(['read', 'grep', 'find', 'ls', 'codemode', 'tool_search']);
const EDITS = new Set(['edit', 'write']);
// Their question shows only the command.
const SHELLS = new Set(['bash', 'bash_background', 'powershell']);
// Git, Gentle Shell, Claude and Antigravity run what is written here: a change
// is a command.
const RUN_BY_OTHERS = new Set(['.git', '.pi', '.claude', '.agents', '.agent', '_agents', '_agent']);
const ALLOW = 'Allow once';
// The one a role keeps for as long as it runs.
const FOR_SESSION = 'Allow for this session';
const DENY = 'Deny';
const LONGEST = 4000;

/** Whether `name`, in the folder, can be another name of one of those. */
function hidesOne(name) {
  // Windows takes `.pi::$INDEX_ALLOCATION` and `.pi.` as `.pi`, and macOS `ſ`
  // as `s`.
  return RUN_BY_OTHERS.has(name.toLowerCase()) || /:|[. ]$/.test(name) || /^[._].*[^\x00-\x7f]/s.test(name);
}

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
    && !names.some(hidesOne);
}

/** Pi looks for other spellings of a file to edit that isn't there. */
function isThere(path, cwd) {
  return lstatSync(resolve(cwd, path), { throwIfNoEntry: false }) !== undefined;
}

function goesOn(edits, { toolName, input }, cwd) {
  try {
    if (FREE.has(toolName)) return true;
    return edits && EDITS.has(toolName) && inside(input.path, cwd)
      && (toolName !== 'edit' || isThere(input.path, cwd));
  } catch {
    return false;
  }
}

function title({ toolName, input }) {
  const about = EDITS.has(toolName) ? input?.path : SHELLS.has(toolName) ? input?.command : undefined;
  const text = typeof about === 'string' ? about : JSON.stringify(input) ?? '';
  const more = text.length - LONGEST;
  return `Allow ${toolName}? ${more > 0 ? `${text.slice(0, LONGEST)}… (${more} more characters)` : text}`;
}

export default function asks(pi) {
  // Anything but this one asks for everything.
  const edits = process.env.GENTLE_SHELL_CHILD_MODE === 'yolo';
  // The tools the user allowed for the rest of this run, which is one role's.
  const allowed = new Set();
  pi.on('tool_call', async (event, ctx) => {
    if (goesOn(edits, event, ctx.cwd) || allowed.has(event.toolName)) return undefined;
    let answer;
    try {
      answer = await ctx.ui.select(title(event), [ALLOW, FOR_SESSION, DENY]);
    } catch {
      // Nobody could be asked.
    }
    if (answer === ALLOW) return undefined;
    if (answer === FOR_SESSION) {
      allowed.add(event.toolName);
      return undefined;
    }
    return { block: true, reason: `The user didn't allow ${event.toolName}. Don't try the same another way.` };
  });
}
