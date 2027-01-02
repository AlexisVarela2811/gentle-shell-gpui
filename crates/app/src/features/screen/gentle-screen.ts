// Gentle Shell GPUI: the `screen` tool. Agents launch desktop apps, look at
// their windows and use them, through `gentle-screen` (the app's command);
// a screenshot comes back as an image the conversation shows. Input only
// reaches apps this tool launched. Written by the app; edits here are
// overwritten.
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";
import { StringEnum } from "@earendil-works/pi-ai";
import { Type } from "typebox";
import { execFile } from "node:child_process";
import { promises as fs } from "node:fs";

// The app's executable, filled in when the app writes this file.
const APP = __GENTLE_APP__;

// __HOST_PATH__

const OPS = ["launch", "windows", "elements", "screenshot", "click", "type", "key", "scroll", "plan", "quit"];

type Json = Record<string, unknown>;

// What click, type, key and scroll take, alone or as a plan's step.
const INPUT = {
	element: Type.Optional(
		Type.Integer({ minimum: 1, description: "click, type, key, scroll: a number from the window's last elements, instead of x and y" }),
	),
	x: Type.Optional(Type.Number()),
	y: Type.Optional(Type.Number()),
	button: Type.Optional(StringEnum(["left", "right", "middle"])),
	count: Type.Optional(Type.Number({ description: "click: 2 for a double click" })),
	text: Type.Optional(Type.String({ description: "type: what to type; wait text: what to wait for (any case)" })),
	keys: Type.Optional(Type.String()),
	dy: Type.Optional(Type.Number({ description: "scroll: pixels, positive is down" })),
	foreground: Type.Optional(
		Type.Boolean({ description: "click, type, key, scroll: bring the app to the front (moves the pointer) instead of trying the background first" }),
	),
	per_key: Type.Optional(Type.Boolean({ description: "type: one key event per character (slower)" })),
};

/** Runs one operation; its `{ok}` or `{error}` answer. */
async function run(op: Json, agent: string, signal?: AbortSignal): Promise<Json> {
	const app = await hostPath(APP, signal);
	const { promise, resolve, reject } = Promise.withResolvers<Json>();
	const env = op.op === "launch" ? process.env : cursorEnv(app, agent);
	execFile(app, ["--screen", "--json", JSON.stringify(op)], { env, signal, maxBuffer: 8 << 20 }, (error, stdout, stderr) => {
		const text = stdout.trim();
		if (text) {
			try {
				return resolve(JSON.parse(text) as Json);
			} catch {}
		}
		reject(launchError(app, error, stderr, "gentle-screen"));
	});
	return promise;
}

export default function gentleScreen(pi: ExtensionAPI) {
	pi.registerTool({
		name: "screen",
		label: "Screen",
		description:
			"Launch a desktop app, look at its windows and use it, to check what you built. " +
			"launch {command: [program, ...args], app?, cwd?, wait?} starts it and answers its first window, the pid to quit it by and, on macOS, the window's elements (app names the app when the command hands off, e.g. ['open', '-n', '-a', 'Calculator'] with app 'Calculator'; -n starts a separate copy: a window in one that was already running, maybe the user's, is never taken). " +
			"windows {app?, pid?} lists windows (frontmost first). screenshot {window | app | pid} shows you a window (or the whole screen with none). " +
			"elements {window} answers what a window you launched has, as numbered text (macOS only; launch already did for the first one): role, label, value and state, one per line, nested. " +
			"Prefer it to screenshots and coordinates whenever the window has elements: pass element: <number> to click, type, key or scroll instead of x and y (type and key focus it first). " +
			"An element keeps its number while it's there. Error kind 'stale' means the number's element is gone or can't be told from another, and nothing was sent: ask elements again. " +
			"After elements, inputs with screenshot: true and plans also answer changes: lines with + (new), - (gone) and ~ (changed), so you needn't ask again. " +
			"click {window, x, y, button?, count?}, type {window, text, per_key?}, key {window, keys: 'enter', 'cmd+s', 'ctrl+shift+tab'}, scroll {window, dy, x?, y?}: x and y are pixels of that window's screenshot. " +
			"Pass screenshot: true on click, type, key or scroll to get the window's screenshot after the input in the same answer: use it instead of a separate screenshot call. " +
			"plan {window, steps} does several of them in one call and answers one screenshot at the end: prefer it whenever you already know the next steps. " +
			"Its steps are click, type, key and scroll as above, and wait {until, timeout?}: 'stable' (the window stopped changing), 'opened' (a new window, by title? if given; the next steps go to it), 'closed' (it went away; the next steps go back to the plan's window) or 'text' (an element shows text; macOS only). " +
			"Add a wait after a step that loads, opens or closes something. It stops at the first step that fails and says which: the steps before it did happen, so go on from the screenshot instead of repeating them. " +
			"type sends text in chunks; per_key: true sends one key event per character, for an app that only takes the first character of what you type. " +
			"An Electron or Chromium app stops drawing while other windows cover it, and its screenshots, elements and changes lag behind: launch it with --disable-backgrounding-occluded-windows --disable-renderer-backgrounding. " +
			"quit {pid} stops an app you launched. Input only reaches apps launched with this tool, never the user's own. " +
			"On macOS input reaches the app in the background when it can (a control pressed or a text field focused through Accessibility, keys without cmd sent to the app, a scroll bar moved): the user's pointer and front app stay. Otherwise (cmd shortcuts, right or double clicks, a canvas or editor, no scroll bar) it brings the app to the front and moves the pointer. " +
			"Each input answer says which: mode 'background' or 'foreground'. foreground: true always takes the front path. If the launched app can't be brought to the front, input fails without sending anything. Check each step with its changes or a screenshot (screenshot: true on the input itself).",
		parameters: Type.Object({
			op: StringEnum(OPS, { description: "What to do" }),
			command: Type.Optional(Type.Array(Type.String(), { description: "launch: the program and its arguments" })),
			app: Type.Optional(Type.String({ description: "An app's name (part of it)" })),
			cwd: Type.Optional(Type.String()),
			wait: Type.Optional(Type.Number({ description: "launch: seconds to wait for a window (20)" })),
			pid: Type.Optional(Type.Number()),
			window: Type.Optional(Type.Number({ description: "A window id from windows or launch" })),
			...INPUT,
			screenshot: Type.Optional(
				Type.Boolean({ description: "click, type, key, scroll: also answer the window's screenshot after the input" }),
			),
			steps: Type.Optional(
				Type.Array(
					Type.Object({
						op: StringEnum(["click", "type", "key", "scroll", "wait"]),
						window: Type.Optional(Type.Number({ description: "Another window than the plan's current one" })),
						...INPUT,
						until: Type.Optional(StringEnum(["stable", "opened", "closed", "text"], { description: "wait: for what" })),
						title: Type.Optional(Type.String({ description: "wait opened: part of the new window's title" })),
						timeout: Type.Optional(Type.Number({ description: "wait: seconds before it fails (5, at most 60)" })),
					}),
					{ description: "plan: what to do, in order" },
				),
			),
		}),
		// Clicks and keys of one message must not overlap.
		executionMode: "sequential",
		async execute(_id, p, signal, _onUpdate, ctx) {
			const agent = ctx?.sessionManager?.getSessionId?.() || String(process.pid);
			const answer = await run({ ...p }, agent, signal);
			if (answer.error) throw new Error(JSON.stringify(answer.error));
			const ok = (answer.ok ?? {}) as Json;
			// As plain lines: quoted inside JSON, they'd cost the model more to read.
			if ((p.op === "elements" || p.op === "launch") && typeof ok.elements === "string") {
				const { elements, truncated, ...launched } = ok;
				const cut = truncated ? "\n(cut short: the window has more than this)" : "";
				const before = p.op === "launch" ? `${JSON.stringify(launched)}\n` : "";
				const id = p.op === "launch" ? (ok.window as Json).window : ok.window;
				return { content: [{ type: "text", text: `${before}Elements of window ${id}:\n${elements}${cut}` }], details: undefined };
			}
			const { screenshot: _shot, ...rest } = ok;
			// A screenshot, or an input's (`screenshot: true`) or a plan's beside `done`.
			const shot = (p.op === "screenshot" ? ok : ok.screenshot) as Json | undefined;
			if (shot && typeof shot.path === "string") {
				let data: string;
				let path: string | undefined;
				try {
					// Finish translating even after cancellation so finally can remove the file.
					path = await hostPath(shot.path);
					signal?.throwIfAborted();
					data = (await fs.readFile(path)).toString("base64");
				} catch (error) {
					if (p.op === "screenshot") throw error;
					// The input already happened: say so, never as a failure to retry.
					const answer = { done: true, ...rest, screenshot_error: `the screenshot could not be read: ${(error as Error).message}` };
					return { content: [{ type: "text", text: JSON.stringify(answer, null, 1) }], details: undefined };
				} finally {
					if (path) await fs.rm(path, { force: true }).catch(() => {});
				}
				const what = shot.window ? `window ${shot.window}` : "the screen";
				const { changes, changes_error: unread, ...other } = rest;
				let changed = "";
				if (typeof changes === "string") changed = changes ? `Changes:\n${changes}\n` : "No element changed.\n";
				else if (unread) changed = `Changes could not be read: ${JSON.stringify(unread)}\n`;
				const done =
					p.op === "screenshot"
						? ""
						: p.op === "plan"
							? `${JSON.stringify(other)}\n${changed}`
							: `${p.op} done (mode ${ok.mode}). ${changed}`;
				return {
					content: [
						{ type: "text", text: `${done}Screenshot of ${what} (${shot.width}×${shot.height}; click in these pixels)` },
						{ type: "image", data, mimeType: typeof shot.mime === "string" ? shot.mime : "image/png" },
					],
					details: undefined,
				};
			}
			return { content: [{ type: "text", text: JSON.stringify(ok, null, 1) }], details: undefined };
		},
	});
}
