<a id="top"></a>

# Features

Everything the Gentle Shell app does, screen by screen. The [README](../README.md) is the short tour; this page is the full reference. To install the app, see [Install](install.md).

| Section | What's in it |
| --- | --- |
| [How it works](#how-it-works) | One Gentle Shell per tab, and the limits of an RPC host. |
| [Your workspace](#your-workspace) | The [Command center](#command-center), workspaces and tiling, vertical tabs, `gsd` and the folder explorer, terminals, files, Git, the command palette, sessions, instances and notifications. |
| [The conversation](#the-conversation) | Start screen, streaming answers and tool cards, the composer, attachments, session chips, changed files and sounds. |
| [Generative UI](#generative-ui) | Diagrams, panels, run plans, change review, sequence diagrams, data models, state machines, timelines and HTML pages. |
| [Agents and control](#agents-and-control) | Agents, profiles, permissions, review mode, where agents run, providers, and usage. |
| [Build, test and preview](#build-test-and-preview) | Gentle Design, the in-app browser, devices, Maestro and architecture docs. |
| [Make it yours](#make-it-yours) | Configuration, themes, animated backgrounds, music and the water reminder. |
| [Known gaps](#known-gaps) | What is missing or not tested yet. |

<p align="center">
  <img src="assets/brand/terminal-divider.svg" width="480" alt="">
</p>

<a id="how-it-works"></a>

## How it works

### One Gentle Shell per tab — The app hosts, Shell does the work

A native desktop app for [Gentle Shell](https://github.com/Gentleman-Programming/gentle-shell), built in Rust with [GPUI](https://gpui.rs) and [GPUI Kit](https://github.com/longbridge/gpui-kit). Use Gentle Shell from a window instead of a terminal. The layout follows [Tern](https://stencil.so/tern): translucent glass chrome, tabs in the title bar, a centered composer, and tool calls shown as cards.

The app does not reimplement Gentle Shell. Each agent tab runs Gentle Shell (`gentle-shell --mode rpc`), or [your own Claude Code or Antigravity](#claude-and-gemini-by-subscription--two-providers-more) with your own sign-in. The app talks to Gentle Shell over Pi's [RPC protocol](https://pi.dev/docs/latest/rpc), so el Gentleman, ODD, Gentle Agents, permissions, Engram memory, review, skills and every extension run unchanged. The app sets `GENTLE_SHELL_INTERACTIVE_HOST=1`, which enables `ask_user_question` dialogs and the live helper activity feed. Gentle Shell's own screens are terminal-UI components that never reach an RPC host, so the app rebuilds them natively from the same files and events.

<details>
<summary><kbd>More</kbd> <strong>Limits of an RPC host</strong> — what a window can't do that the terminal can</summary>

<br>

- With a Gentle Shell older than 4.8 (no Desktop channel): no model, tokens or cost for live helpers, no Claude subscription windows, and helpers and background jobs can only be stopped by the agent.
- Auto permission mode may refuse actions: Gentle Shell does not count RPC input as a live human decision.

</details>

<p align="right"><a href="#top">Back to top ↑</a></p>

<p align="center">
  <img src="assets/brand/terminal-divider.svg" width="480" alt="">
</p>

<a id="your-workspace"></a>

## Your workspace

<a id="command-center"></a>

### Command center (⌘⇧H) — Every agent in one place

<img width="100%" src="images/command-center.jpg" alt="The Command center: the message box on top, the sessions of two machines as cards with their state, to-do and subagents, and at the side the two sessions that need you and the one that failed">

The app opens here, unless you open it with a folder or a message. ⌘⇧H (Ctrl+Shift+H elsewhere) brings you back from any tab, and pressed again it returns to the tab you were on. Opening it starts no agent.

**The first time.** With nothing open on any machine, the Command center is only a question, the box and three ideas, over a rose that opens. Start typing at any moment, or choose an idea: it fills the box, and nothing is sent until you send it. Under the text, **in** says the folder it works in and changes it, and **with** says your default model and opens [Profiles](#profiles--model-and-effort-per-agent). You don't need a folder to begin: the app asks for one when you send, or choose it in **in a folder you choose**. The rose closes with your first message, the box goes up, and your session shows under it. Close your last session and it greets you again. With reduced motion, Scene motion on Still or power saving, everything is there at once. Closing the last thing you had open brings you here too, and the rose opens again.

**One box.** With nobody chosen, what you write starts a new session; the button under the text says where, and changes it. **+ New session**, right under the box, goes back to a new session from anywhere: it asks in which workspace or connected machine, keeps what you had written and creates nothing until you send it. The last row of that menu, **Another folder or machine…**, opens the **Switch workspace** panel (⌃⌘K, Ctrl+Alt+K elsewhere) over the Command center, to open a folder or a session on a machine that isn't in the menu. The Command center stays whatever you pick there, or in the folder explorer it leads to, and what you had written stays as it was. A workspace or a machine only becomes where the new session goes, and opens nothing. So does a folder whose workspace already has an agent. In a folder without one, an agent starts in a tab behind and the box writes to it, as it does to a session you pick on a machine. A terminal or a file opens in a tab behind too, with a button that goes to it. Nothing is sent until you send it. If what you pick can't open, the Command center says why and nothing changes; Esc there brings you back with everything as it was. The same panel opened by its shortcut, the sidebar or a menu goes to what you pick. Choose a session in the map and the box writes to that one. Choose a subagent and your message goes to its session, naming that subagent: a subagent only listens to its session. If an agent refuses a message, it comes back to the box with the reason.

You can dictate in the Command center as in a session: the microphone button next to **Send**, or Ctrl+Shift+Space while you write. It uses the voice of a session that runs on this computer, the chosen one when it does; never one on another machine, and it starts none. With no such session the button is off and its tooltip says why. What you dictate goes to the Command center's input, whichever session you choose meanwhile, and is sent only if you press Enter: pressed while it records, it stops and sends the text, once it is ready, to who was chosen then. If that was a new session in a workspace or on a machine that is gone by then, the text stays in the input and the screen says why. Esc discards the recording. Leaving the Command center stops it and keeps the text in the input.

You can attach files, images and long pastes as in a session: with the button next to **Send**, by pasting, or by dropping them anywhere on the screen. They go with your message to whoever you choose, and a message can be only that. If they can't go, the screen says why and keeps them with your text: a model that takes no images, an answer to a question, which is only text (a long paste goes whole), or a file for a session on another machine, where only images go from here: who gets the message is known when you send it, and a file is copied to its machine when you attach it. Open that session and attach the file in its tab. A message sent while something attached is still being read doesn't go either: send it again.

What you write in the Command center and don't send is still there after closing and opening the app, with what you attached, for the same session or new session, also a message its agent refused or that was too large to send. If the connection is lost before the agent answers, nobody knows whether it arrived: when the conversation doesn't show it, it comes back to the composer of its session's tab, with a notice. It is sent only when you send it, and until then no agent starts. A session on another machine waits for that machine to be connected; if its session closed, the text stays and goes to nobody until you choose somebody else.

**Who needs you.** The sessions that ask something are numbered, the oldest question first, and the ones that failed come under them with the reason. Press a number to open its question.

<img width="100%" src="images/command-center-question.jpg" alt="A question open in the Command center: what is happening, what was done, what can go wrong, what the agent recommends and what it does without an answer, over three options to choose from">

The question shows what the agent said about it: what is happening, what was done, what can go wrong, what it recommends and what it does if you don't answer. Choose an option, or answer in your own words in the box when the question takes them. **Later** leaves it at the end of the list. A few questions can only be answered in their own tab; the panel says so, and **Open session** takes you there.

**The map.** A box for each machine, and in it a card for each session: its project, its state, how far its to-do is and up to three of its subagents, the latest first, with a count of the rest; the ones at work or waiting get those three places before the others. The arrow on the card folds them into one line that counts them, there and in the panel of the session, and shows them again (`-` does it from the keyboard). Sessions that are asleep, and the quiet ones past a machine's twelve cards, fold into one line. **Find a session** searches by name, project, question or subagent. A session that isn't open in the app yet, here or on another machine, doesn't show its to-do or its subagents until you load or open it.

<img width="100%" src="images/command-center-session.jpg" alt="A session chosen in the map: at the side what it last said, its to-do with two of five tasks done and one blocked, and its three subagents with their state">

Choose a session to read what it last said, its whole to-do and its subagents. Choose a subagent to read what it needs, what it was asked and what it did.

The last button over the map, **Minimal view**, leaves each card with only its name, project and state, without subagents, tasks or notices, so more sessions fit. Press it again to go back, with what you had folded as it was. The app remembers it.

Choosing a session in the Command center starts nothing. When it isn't open yet, or sleeps, its context offers **Load session**: it opens that session's tab in the background, and you stay in the Command center with what you were writing. Its agent starts, or wakes, as when you open the tab; one that its server already runs is only followed. If it can't load, the context says why and lets you try again; for a session that slept when its machine came back, it offers **Load session** again after 30 seconds with no answer. A session on a machine out of reach doesn't offer it.

When an agent opens a session while you are in the Command center (it runs `gsd <folder> -p "…"` or `gsd a`), the session joins the list there, working or ready, and you stay where you were, with what you were writing. A folder that isn't a workspace yet becomes one, which is all that `gsd <folder>` alone does there. `gsd` typed by you still shows the tab it opens, and so does an agent's when you aren't in the Command center.

**Load all**, over the map, does the same at once for every session that isn't loaded, on every machine: the folded and the sleeping ones too, whatever the search finds, but not the ones out of reach. It says how many they are, and goes when none is left. Each one that can't load says why in its own context, and the others go on. All their agents start or wake at the same time, which takes memory and processor when they are many. The history isn't touched.

Next to **Open session**, a button says the [profile](#profiles--model-and-effort-per-agent) the chosen session uses. It opens the same list as the button of the session's composer, with the profiles of the machine where it runs, and uses the one you choose in that session only. You stay in the Command center with what you were writing, unless you open the library of profiles. It shows once the session is loaded, when its composer has that button too.

A session you send a message to from the Command center says **working** on its card, in its context and in the totals from then until its turn ends, fails or is stopped, also while its agent wakes or compacts the conversation first. If its agent refuses the message, it goes back to what it was.

**Close session**, the last action in a session's context, closes that session and no other: the rest of a split tab stays, in any workspace, and you stay in the Command center with what you were writing. A quiet one closes at once, and its notice (or ⌥⌘T) brings it back for 5 minutes as it was. It asks first when it would cut something short (it works, its subagents do, it is starting, it waits for your answer, or a message waits for it), and when its server can't undo it. A workspace left without tabs stays open. It doesn't close while its machine can't be reached, while its agent is still being started, or, where its server can undo it, while another device is following it; where its server can't, it closes for every device. The Command center says when it didn't close, and when its machine didn't say whether it did within 10 seconds. A tab with several panes that isn't loaded yet doesn't offer it until you load it, nor does a session on a machine out of reach or taken off your list.

When an agent writes to another one, a light goes between them and a note says who wrote and what. So do the messages that Claude's own sessions on this computer send each other, which also show in the conversation that gets them as a card with who wrote it. Nothing moves unless something happened, and with reduced motion the same is told without movement.

**Web pages.** The pages beside your sessions are beside the Command center too: the same ones, in the same place, without loading again. A link in what a session or a subagent last said opens there, at the right, and you stay in the Command center; with **Open pages** set to your browser, it opens outside as before. In a window with no room for both, the page floats over it, as over a session, until you hide it.

**Your other machines.** The machines you added in **Configuration → Remote access** have their own box in the map, and you can start a session on them, in the folder you choose. A machine that can't be reached keeps its sessions on the map and says so. In that same page, under each machine, **Let its agents and this computer’s write to each other** is off at first. A message from another machine never counts as your permission. [How it works](remote.md#agents-of-two-machines-writing-to-each-other-intercom).

**The phone.** It opens on the same Command center: who needs you, what failed, and the sessions of each machine. Tap a session to see its card, with what it was asked, what it did and said, its to-do and its subagents. [Set up your phone](remote.md#quick-start-your-phone-in-five-minutes), or [read all it does](remote.md#the-command-center-on-the-phone).

<table>
  <tr>
    <td align="center"><img src="images/phone-command-center.jpg" width="240" alt="The Command center on the phone: a question that waits for you, and the sessions of two machines, with their to-do and their subagents"><br><sub>Who needs you, and who does what</sub></td>
    <td align="center"><img src="images/phone-session-card.jpg" width="240" alt="A session's card on the phone: what it was last asked, what it did and said, its to-do with one task blocked, and its two subagents"><br><sub>A session's card</sub></td>
  </tr>
</table>

<details>
<summary><kbd>More</kbd> <strong>What it needs, and its known limits</strong></summary>

<br>

- Update Gentle Shell to gentle-pi 5.6.0. With an older one the Command center works, but questions come without their context and agents on different machines can't write to each other by themselves. To answer from the phone, update `gentle-shell-server` on each machine too.
- Agents on Windows can write to the ones on another machine, but can't be written to yet.
- The switch that lets the agents of two machines write to each other was tried with simulated machines, not on two real ones yet.
- Text you have not sent is kept in `workspaces.json`, in the app's data folder, without encryption. So are its images, in the `command-center` folder next to it, which only your user can read, until you send or remove them. One the app couldn't read again, couldn't delete before it closed, or that a crash left behind, stays there. An attached file isn't copied: only where it is.
- With the window under about 1000 px wide, choosing another session moves the map.
- On the phone, if you choose another session while an answer with several options is being sent, it can stop halfway. The question stays open and you can finish it.
- On the phone, an image attached in a conversation and not sent is lost when you leave that conversation. The text stays.

</details>

---

### Workspaces and tiling — Every project in its place

Manage Desktop workspaces from your terminal with the installed `gsd` command:

```sh
gsd workspace list --json
gsd workspace current
gsd workspace create frontend .
gsd workspace switch frontend
gsd workspace rename frontend web
gsd workspace set-root web ./src
gsd workspace remove web --force
```

`gsd workspace --help` lists the commands. Relative paths are resolved from the calling terminal. List and current read the live state when Desktop is open, otherwise the last saved state; mutations start Desktop if needed. Switching keeps other agents running. Changing a root only affects Files and future tabs; existing tabs keep their own working folders. Removing a workspace closes its tabs and stops its agents, but keeps files and conversations; `--force` explicitly confirms this. Each workspace still has one root. Use `gsd ./workspace` to open a directory literally named `workspace`.

Named workspaces (each with its own folder and tabs), saved and restored; agents in other workspaces keep running while you switch. An agent tab is named after its conversation, as Tern does: after your first prompt the tab's model writes a short title (2–6 words, in the prompt's language; one quick extra request with no tools or thinking) and the session takes it as its name. Until it arrives the tab shows your first prompt's first line; `/name` or a name Gentle Shell gives the session wins over it. Restored tabs show their name from the first frame, before they are opened again. A restored agent tab shows its conversation, read from its session file, while its Gentle Shell starts; what you type waits in the composer until it's ready. A dot on the title bar's workspace chip says an agent in another workspace is working (accent), needs you (amber) or finished while you weren't looking (green) (with vertical tabs, each project row also carries its own dot), and the switcher (⌃⌘K) shows which: "working", "needs you" or "finished" on each workspace. The green "finished, unseen" dot also marks the agent's own tab, its row in the vertical tabs sidebar and its outline in the compact rail. When several apply, the strongest wins: needs you, then working, then finished. It clears when you focus that pane while the window is active and no screen covers it. A failure of the agent clears it too, and only a new finished run brings it back. The bell and its notifications are unchanged.

In the expanded vertical sidebar, right-click a workspace and choose **Project group…**. Enter a name to create or join a group; clear the name to ungroup that workspace. Click the group header to hide or show all its workspaces and sessions without stopping them; its dot still shows when an agent inside works or needs you. Right-click the header (or use its `…` button) to rename the group, give it an icon, color or static image logo, open a folder into it, or ungroup all its workspaces. The header's `+` opens a folder straight into the group, and dropping a workspace on the header adds it at the end. Dropping a workspace on another workspace's row moves it there, into that row's group or out of any group. To take a workspace out of its group and place it first, drag it onto the **Workspaces** heading. This also works when every workspace belongs to a group. Next/previous workspace and the numbered workspace shortcuts follow the sidebar's order, folded groups included. Membership and folding survive a restart. Searching for a workspace or session can reveal a match inside a folded group without unfolding it permanently.

Closing a workspace's last tab (⌘W, the tab's close button or its menu) asks whether to close the workspace too: **Close workspace** removes it and shows the one you used before it, **Keep it open** keeps it as before, and **Don't ask again** remembers the answer. **Configuration → General → Workspaces** changes it later (Ask, Close workspace or Keep it open). With only one workspace nothing is asked and it stays. Files and conversations stay on disk either way. With no tab left in any workspace, the Command center shows.

<details>
<summary><kbd>More</kbd> <strong>Switching, panes and tiling</strong></summary>

<br>

Tabs split into panes: agent, terminal or file. Panes tile like Hyprland's dwindle: ⌘D adds a pane by splitting the focused one along its longer side, so panes spiral in instead of lining up in one row (a pane too small to halve opens the new one as a tab). Split right and split down (⌘⇧D) sit in the menu, and the palette adds split left and split up. Panes have no header: new pane, split down and close pane (⌘W) sit in the title bar and act on the focused pane; hovering the close button marks the pane it would close, and its tooltip names it. Closing an agent that is working or waiting for your answer asks first. Quitting (⌘Q, Ctrl+Q elsewhere, the menu or the window's close button) asks too when it would stop something, and says what: agents at work or waiting for your answer, subagents and background jobs (quitting stops every agent's backend with them), commands running in this computer's terminals, and files with unsaved edits; **Cancel** keeps everything, **Quit anyway** quits. With nothing running it quits at once. Closing the shown tab goes back to the tab you were on before it, if it is still open. Every close can be undone: the notice that follows reopens it, and so does ⌥⌘T (Ctrl+Alt+Shift+T elsewhere, also in the palette and menu), most recent first: agents come back with their conversation, in the same place in the layout. The palette moves focus between panes by direction (Focus pane left / right / up / down) and resizes the focused pane (Resize pane left / right / up / down): a resize moves the focused pane's nearest border in that direction, like tmux — the border on that side moves outward and grows the pane when there is one, otherwise the border on the opposite side moves the same way and shrinks it. Pane mode, also from the palette, stays on for several actions at once: `h j k l` move focus (visible browser cards included, even under a floating card: the chosen card shows the pane highlight, `z` zooms or restores it, split, close and resize do nothing until a pane is chosen, and leaving the mode on a card gives it the keyboard), `H J K L` resize, `v` / `s` split right / down, `x` closes the pane, `z` zooms or restores it, and Esc or Enter leave it, as does clicking into a pane or anything else that takes the keyboard (a PANE badge shows in the title bar while it's on). ⌘] / ⌘[ move focus (F6 / Shift+F6 on Windows and Linux). Drag a divider to resize. Drag a pane's grip onto another pane: near an edge it moves to that side (the zone lights up), in the middle the two swap. Drag a tab of the same workspace (from the sidebar or the tab bar) onto a pane of the shown tab to split it: near an edge its panes join on that side, in the middle along the pane's longer side, as ⌘D does; the dragged tab is gone and its agents keep running. No zone lights up on the shown tab itself, on a tab of another workspace, or on a pane too small to halve. To leave a split, drag the pane's grip onto a tab in the tab bar or the sidebar: the pane gets a tab of its own in that place (a pinned tab's pane stays among the pinned tabs), and the panes it leaves keep their layout; dropped on another workspace's row in the sidebar, it moves to that workspace in a tab of its own. The title-bar panes menu and the palette also have **Move to new tab** (the focused pane, in a tab of its own right after this one) and **Unsplit tab** (every pane in its own tab, in order, the focused one still shown); agents keep their session. ⌃⌘K switches workspace. The sidebar remembers whether it was open.

Keyboard commands reach the main actions directly: ⌘1…⌘9 (Ctrl+1…9 elsewhere) go to tab N (9 is the last tab), ⌃⌘] / ⌃⌘[ (Ctrl+Alt+Page Down / Page Up elsewhere) go to the next / previous workspace in the sidebar's order and ⌃⌘1…⌃⌘9 (Alt+1…9 elsewhere) to workspace N (9 is the last one), ⌥⌘] / ⌥⌘[ (Ctrl+Shift+Page Down / Page Up elsewhere) go to the next / previous agent tab in this workspace, skipping terminal, file and canvas tabs (all of them wrap around, and the palette lists them as Next / Previous workspace and Next / Previous agent with the keys bound now), ⌘⇧H (Ctrl+Shift+H) shows the Command center and, pressed there, goes back to the tab you were on, ⌘L (Ctrl+Shift+L) focuses the composer (in the Command center, its message), ⌘⇧B (Ctrl+Shift+B) focuses Files, and ⌘⇧G (Ctrl+Shift+G) focuses the Git changes list. Press ⌃Space (Ctrl+Space) for a one-shot leader, then one more key: `h j k l` focus the pane or visible browser card to the left, below, above or right (on macOS the leader also works with the keyboard inside a page, acting from its card, and the page never receives that chord: change or turn off `leader` in the keymap file to keep it for a site; on Linux and Windows click the card header first), `z` zooms the focused pane to fill its tab or restores the unchanged split (also **Zoom pane** / **Restore split** in the Panes menu; with Ctrl+A configured as leader, press Ctrl+A then `z`), `v` / `s` split right / down, `x` close a pane, `u` reopen the closed one, `c` / `t` / `Shift+C` open an agent / terminal / canvas tab, `Shift+A` / `Shift+T` split the focused pane with an agent / a terminal, `n` / `p` next / previous tab, `1…9` go to tab N, `i` focus the composer, `f` focus Files, `g` focus Git changes, `b` toggle the Files sidebar, `Shift+B` compact or expand the tab sidebar, `w` browse the tabs in the sidebar (arrows move, Enter opens, Esc returns; `j k gg G` with Vim keys on; with horizontal tabs or the icon rail it opens the palette on Tabs), `:` (or `Shift+;`) open the command palette, `Shift+W` switch workspace, `}` / `{` next / previous workspace, `]` / `[` next / previous agent tab, and Space toggle pane mode. Esc cancels and returns focus to where it was. While a sequence is pending (the leader, or `g` of `gg` in a list) and in pane mode, a which-key panel at the bottom of the window lists the keys that can come next and what they do. The app owns ⌃Space, so a lone ⌃Space no longer reaches programs in a terminal (Emacs' set-mark, a tmux prefix, the NUL byte): press it twice to send it there, or set `"leader": null` in the [keymap file](integrations.md#keymap-file-sharedkeymaprs-gentle_corekeymap) to turn the leader off. On macOS, ⌃Space is also the system shortcut to switch input sources, which the system takes before the app: turn it off in System Settings › Keyboard › Keyboard Shortcuts › Input Sources to use the leader there. While a screen is open over the workspace (Configuration, Profiles, the palette, Sessions…), the shortcuts that act on the panes and tabs behind it (new tabs and panes, splits, zoom, tab, workspace and agent switching, focusing panes, the composer, Files or Changes, the sidebars, reopening, pane mode) do nothing, ⌘W (Ctrl+W elsewhere) closes the screen as Esc does and never the pane behind it, and the title bar takes no click, hover or scroll until the screen closes (the window's own controls and dragging still work); the activity rails stay usable, and a shortcut that opens another screen replaces the open one. Tooltips, the title-bar menus and the palette's rows name the keys bound to each command right now, your `keymap.json` changes included.

</details>

---

### Optional vertical tabs — Projects and agents at a glance

Tabs remain horizontal by default. To move them to the left, choose **Configuration → Appearance → Panels & tabs**, use the title-bar layout button, right-click the empty area of the tab strip, or search **View: Show tabs vertically** in the command palette. The selection is saved across launches. **Files / Changes / Branches** always occupies a separate right sidebar; ⌘B (Ctrl+B on Windows/Linux) toggles Files without affecting tab placement.

<details>
<summary><kbd>More</kbd> <strong>Project navigator, pinning and tab actions</strong></summary>

<br>

Drag the inner edge of the vertical sidebar to resize it (200–480 px, at most 40 % of the window); double-click the edge to reset its remembered expanded width to 260 px. Dragging only changes the width: both edges clamp, so a drag never hides, compacts or reopens a panel. The first button of the title bar, or **Show or hide the tab sidebar** in ⌘K, hides and shows the sidebar at any time, and your choice is saved; hiding keeps the tab placement, the active tab and the saved width, and showing it again restores them. Until you choose, it is away only while the Command center has nothing open, together with the tool rails, and comes with the first session; **All tools** in the title bar opens ⌘K there. Browsing the tabs, a machine's bots or compacting the sidebar brings it back. Compacting to the icon rail is a separate choice that also leaves the navigator visible.

The current project stays on the title bar's workspace chip in both placements; with vertical tabs a **+** next to it is **New workspace**. Every **New workspace** (that **+**, the sidebar's and the icon rail's folder button, the right-click menus) opens the palette on Workspaces, like **Search workspaces…** (⌃⌘K, Ctrl+Alt+K elsewhere): type a name to create a workspace in the current folder, or **Browse folders…** to pick any folder in the explorer (⌘O); a folder with no workspace gets one. Under **Recent folders** it lists the folders you last opened or closed as workspaces that have none open now (deleted workspaces included), most recent first; choosing one opens a workspace there again. To use the icon rail, click the button beside the sidebar's search field, press ⌃Space Shift+B (Ctrl+Space Shift+B), run **Compact or expand the tab sidebar** in ⌘K, check **Compact sidebar** in the workspace chip's menu or the right-click menu on empty sidebar space, or choose **Navigator style → Icon rail** in **Configuration → Appearance → Panels & tabs**; the rail's top button (or the same keys) expands it again. In the rail each project is a tile with its sessions under it; a click on the tile opens or closes it, like the sidebar's groups (the same saved state, open by default), and a session opens its tab. A closed tile shows its agents' activity on its edge and its tab count in the corner, and names its tabs on hover; **+** under the current project (or an empty one) opens a menu for a new agent tab, a new terminal tab or **Continue last session**, and the **+** on a workspace row opens the same menu for that project. The vertical sidebar is built like the Files sidebar: a search field, then every project as a group that opens in place, several at once, its tabs on an indent guide. A click on a project opens or closes its group, a double-click switches to it, and a tab of another project opens it (switching to it first); while searching, every project with a match opens. Each project shows its badge, its tab count and its agents' activity (a dot: accent while working, amber when one needs you), and a tab's icon takes the same colors; the shown tab is raised with an accent marker on the guide. Right-click a tab for its menu (pin/unpin, rename, close; in the sidebar Move up / Move down are also there, and they step over the tabs the search hides or that list under Machines; it opens on any tab, including ones not loaded yet and tabs of other projects, without loading them: pin, move and close work there, rename needs the tab loaded), drag it to reorder (a move keeps the tab where you put it and switches Tab order to Manual), double-click an agent tab to rename it; pinned tabs stay at the top with a pin. Select several tabs with ⌘-click on macOS or Ctrl-click on Windows/Linux (toggles the tab) and Shift-click (selects the range from the last clicked tab, over the tabs the sidebar search leaves visible; a modified double-click never renames); the selected tabs are highlighted, and right-clicking one of them opens a multi-tab menu with **Pin/Unpin** and **Close** that acts on the whole selection. Drag a workspace row by its name to reorder the projects; the current project, open menus, badge picker, rename field, closed-tab history and saved selections all move with it. Right-click empty space in the sidebar or on the title-bar tab strip for New workspace, Horizontal / Vertical tabs and, with vertical tabs, **Compact sidebar**. **Agent** and **Terminal** at the bottom open a tab in the current project.
Each project's badge shows its initials or an icon you choose, in a color from the current theme. Click the workspace chip in the title bar to switch or search workspaces, or choose **Horizontal tabs** or **Vertical tabs**. With many workspaces it lists the eight you used last (the current one always), in the sidebar's order; **Search workspaces…** finds the rest. The chip stays in the same place in both modes. Right-click a project's badge (in a sidebar row or on the title bar's workspace chip) to open its menu: **Rename** edits the name in place, **Badge…** opens the picker of 32 icons and theme colors, **New agent tab**, **New terminal tab** and **New canvas tab** open a tab in that project, **New tower tab** opens Gentle Tower there (or shows it if it is already open), **New workspace** opens the palette on Workspaces (as above), and **Delete** removes the project (unavailable when it is the only one). With none chosen, the name picks a theme color, so badges follow every theme. The choice is saved with the project.

</details>

---

### Machine workspaces — Folders on another machine, in the sidebar

With another machine added (Configuration → Remote access), the vertical sidebar lists it under **Machines**, with its sessions. Its **+** → **Add workspace…** opens the folder picker on that machine and adds the folder as a workspace under it (a folder the picker couldn't list can't be picked: the reason stays shown), named after the folder (a folder that isn't absolute, such as `~`, adds none; one already added unfolds instead) and starts an agent in it, as opening a folder as a workspace here does: it stays there with no session (**No sessions yet** under it, as under a local one, once the connected machine has listed what it runs) and while the machine is unreachable, its row looks like a local workspace's (the badge with its initials and a color picked from its name, or the icon and color chosen with **Badge…**), its own **+** opens the same menu as a local workspace's, acting on that machine and folder (**New agent** starts a session there in that folder; **New terminal**, while the machine offers terminals, opens one there in that folder; **Continue last session** opens the latest session listed under it, greyed while there is none), and the machine's sessions and terminals running inside it list under it (the innermost, when they nest; a terminal its **New terminal** opens lands there at once, and an open terminal stays where its machine last listed it while that machine is away), counted in its number as a local workspace counts its agent and terminal tabs, the rest under the machine, its sessions grouped by folder. Drag one of the machine's sessions or terminals (open or not) onto one of its workspaces to list it there whatever folder it runs in, or onto the machine to list it in the machine's own list again; that choice is saved and wins over the folder, never changes where the session or terminal runs, and drops onto another machine's rows do nothing. While searching, a machine shows when one of its workspaces' names matches, that workspace with everything in it, and a folded workspace unfolds to show what matches in it (folded again once the search is cleared). Click it to fold its sessions, whose most urgent state (failed, waiting for you, working) then shows on its row; drag it onto another of the same machine's to reorder them. Right-click it for a local workspace's menu, with its labels: **Rename**, **Badge…** (the local badge picker: an icon and a color, saved with it), **Move up** / **Move down** (among that machine's), **New agent tab** (a session there in its folder), **New terminal tab** (only while the machine offers terminals; a terminal there in its folder), **New workspace** (the folder picker on that machine, as **Add workspace…**) and **Delete**, which only forgets it here, at once and without asking: no file there changes and no session stops. While the machine is away, the items that start something there are greyed. **Project group…**, **New canvas tab** and **New tower tab** aren't offered: project groups are this computer's, and a canvas or Tower runs here. Removing a workspace forgets what was dragged under it; removing the machine from Remote access forgets its workspaces and what was dragged too (a machine added back afterwards starts again, and what is made for it is only hidden while it's gone from the host's list). A session closed with undo keeps where it was dragged, so undoing the close brings it back there. Its + reports to a screen reader whether its menu is open, and a machine not connected when an agent is asked of it is said so in the interface's language. Machine workspaces are saved with the others, in their order.

---

### `gsd` and the folder explorer (⌘O) — Open any folder, fast

`gsd` in a terminal opens the folder you're in as a workspace, like `gs` opens Gentle Shell there; `gsd <folder>` opens that folder. To add a tab instead, type `gsd t` for a terminal or `gsd a` for an agent. Both use the current folder’s workspace, creating it with just that tab if needed. They start Desktop if it isn’t running and wait until the tab opens, so your shell receives any error. To open a folder literally named `t`, `a`, or `workspace`, use `gsd ./t`, `gsd ./a`, or `gsd ./workspace`.

In the app, ⌘O (Ctrl+O elsewhere) opens an explorer in the style of [oil.nvim](https://github.com/stevearc/oil.nvim) to pick a folder from the keyboard and open Gentle Shell in it.

<details>
<summary><kbd>More</kbd> <strong>The <code>gsd</code> command and the explorer's keys</strong></summary>

<br>

With the app already running, `gsd` switches the window to that workspace (creating it, with an agent tab) instead of starting a second app, and returns to your prompt at once. Typed in the floating terminal, it leaves that terminal open with the keyboard. The Windows installer puts `gsd` on your user PATH (the uninstaller takes it off); elsewhere, or for a build from source, ⌘K → **Install `gsd` command** writes it to `~/.local/bin` (macOS, Linux) or adds it to your user PATH (Windows). On Windows `gsd` is a `.cmd`: it runs from cmd and PowerShell, not Git Bash. Launching the app itself (Start menu, Finder, Dock) still restores the last workspace, or opens the folder explorer when there is none.

The explorer starts at the focused pane's folder and lists one folder at a time, folders first, git repositories marked `repo`: ↵ or → enters a folder (↵ on a file opens it), `-`, ← or ⌫ goes to the parent and selects the folder you came from, `~` goes home, and typing filters (start with `.` for dotfiles). Type or paste an absolute path instead and ↵ goes there (a file shows selected in its folder): `C:\…` or `\\server\share\…` on Windows, `/…` elsewhere. With agents running in WSL, the explorer starts in that distro's home and browses its tree as Linux paths (`Ubuntu › home › me`), the way an editor attached to WSL does: `~` is the distro's home, a typed `/home/me/project` is in the distro, and the header's **Windows** button crosses to Windows folders (the distro's button comes back). Click a segment of the path to jump there. ⌘↵ (Ctrl+↵ elsewhere) opens the selected folder (or the one shown, when a file is selected) as a workspace with an agent tab, the same as `gsd <folder>`; **Open Gentle Shell here** opens the folder shown; ⌥↵ (Alt+↵) also opens a terminal tab there. A folder that already has a workspace switches to it, however it was reached (symlink, `..`, drive-letter case). It is also in ⌘K and the workspace switcher as **Browse folders**. On the folder it opens on, while nothing is typed, the folders you last opened or closed as workspaces (the last ten, deleted workspaces included) come first under **Recent**: ⌘↵ opens one, ↵ browses into it. A folder gone from disk isn't listed, and comes back if it does.

</details>

---

### Terminal panes — Your login shell, in a real PTY

Your login shell in a real PTY (rio-vt) with the Gentleman colors; ⌘⇧T opens a terminal tab. The cursor is a thin line by default; a program that asks for a block or an underline gets it. Box-drawing lines are drawn to join across rows and columns (the dashed and double ones too), and Block Elements such as `▎` as fills, so a program's borders and bars come out continuous. Images a program prints (Kitty graphics, sixel, iTerm2) are shown in the pane, and image tools (chafa, timg, yazi, viu, `kitten icat`, img2sixel) send them: the pane answers their queries as a graphics terminal. Images a program prints in a local Windows terminal have not been verified: Windows' pseudo-terminal (ConPTY) may not pass them through.

⌘C copies the terminal's selection and ⌘V pastes (bracketed when the program asks for it). Dropping files or folders on a terminal, from Finder (Explorer, the file manager) or the Files panel, types their paths at the prompt the same way, escaped for the shell (`My\ Folder`; a name with a line end or another control character as `$'...'`, so it is never run (zsh, bash and ksh read it back as the same name; fish and dash don't understand it, but still run nothing); single-quoted in PowerShell, so `$VAR` in a name stays as written, and double-quoted in cmd, which has no escape for `%VAR%` and expands it in a name even between quotes; a WSL terminal gets the shell escaping) and followed by a space, and focuses the terminal. A relay pane, which shows a shell of another machine, refuses local drops and image pastes with a short notice, since its shell runs there; a pane whose Runs on backend is an `ssh` command is not refused. On Windows and Linux that is Ctrl+Shift+C / Ctrl+Shift+V, or Ctrl+Insert / Shift+Insert, and on Windows a plain Ctrl+V pastes too, except while a full-screen program (Vim, tmux, less) holds the alternate screen, which gets its ^V (Vim's block selection); on Linux Ctrl+V stays the shell's. On macOS, while a full-screen program runs in the pane (pi, Gentle Shell), ⌘V is that program's own Ctrl+V instead, so it pastes with the key it expects. Ctrl+C is never Copy in a terminal, even with text selected elsewhere in the window: it always reaches the shell. With an image on the clipboard and no text, a paste saves it as a PNG in the temp folder, types its path into the shell as one word, quoted when the shell would read more than one (bracketed when the program asks) and draws nothing over it: the path is plain text in the pane, as any other, and resting the pointer on it shows the whole picture in a card until the pointer moves. The PNG goes away when the pane closes; a paste that cannot save it says so and types nothing.

Ctrl+C still interrupts, and pressed twice within 700 ms at an idle prompt it also closes the pane, as ⌘W does: the first press shows "Press ⌃C again to close" in the pane's corner while the second would close it. Nothing running is ever closed on: a press that stops a command (`sleep 30`) never arms the close, any other key in between starts over, and holding the key doesn't count. The idle check asks the system: on macOS and Linux the shell must own the terminal's foreground and still be the shell (not `exec`'d into `tmux` or an editor; background jobs `&` don't count, as for ⌘W); on Windows it must have no child processes. A terminal on another backend (WSL, a command) can't be checked from here, so there Ctrl+C only interrupts.

On Windows and Linux a focused terminal also receives the app's Ctrl+T, Ctrl+W, Ctrl+B, Ctrl+K, Ctrl+O, Ctrl+Q, Ctrl+[ and Ctrl+] chords, the control keys a shell or Vim relies on; outside a terminal those keys keep their command, and inside one the Shift chords (Ctrl+Shift+T, Ctrl+Shift+W…) still work, and F6 / Shift+F6 move to the next / previous pane. Ctrl+1…9 also stay with the shell (Ctrl+2…8 are terminal control codes, Ctrl+6 is Vim's alternate buffer), so the tab chords work everywhere except a focused terminal. Alt+1…9 stay with the shell too (its digit argument in readline or Emacs), so the workspace N chords also work everywhere except a focused terminal. The next / previous workspace and agent chords (Ctrl+Alt+Page Down / Up, Ctrl+Shift+Page Down / Up) stay the app's inside a terminal. On Windows, AltGr characters (`@`, `#`, `[`, `€`… on Spanish or German layouts) are typed into the terminal as text.

To keep Ctrl for terminals and the composer altogether, **Configuration → Keyboard → Command key** (Linux only) switches the app's own shortcuts from Ctrl (the default) to Super, the Windows key: Super takes Ctrl's place in each of them (Super+K opens the palette, Super+W closes the pane, Super+Shift+T opens a terminal tab), and Ctrl+letter then reaches a terminal or the composer untouched. The change applies at once, without a restart, and is saved in the app's settings. A chord the desktop keeps for Super stays on Ctrl, because the desktop acts on it before the app sees it; the setting lists them for the desktop in use (GNOME: Super alone, Super+L, Super+A, Super+V, Super+Tab, Super+1…9…; KDE Plasma: Meta+W, Meta+E, Meta+T…; any other desktop: both lists), and Keyboard › Shortcuts shows each shortcut's keys in use. Hints and tooltips name the key chosen. Editing keys inside a view (Copy, Paste, Undo, Save, Select all in the file tree, the editor and a canvas) stay on Ctrl, as in any Linux editor. On Windows the setting is not offered and the app's shortcuts stay on Ctrl: Windows keeps Win with any letter or digit for itself (Win+L, Win+D, Win+E, Win+K, Win+1…), so Super could only take a scattered few of them. On macOS ⌘ is the command key and nothing changes.

---

### Files sidebar (⌘B) — Files, changes and branches beside the agent

Drag its inner edge to resize it (same limits as the vertical sidebar) and double-click the edge to reset it. Dragging only changes the width; use ⌘B (or the title-bar button) to hide and show it. The width is remembered.

Files, Changes and Branches tabs. The tree respects `.gitignore` (⋯ → Show Ignored Files lists the rest dimmed), navigates with the arrow keys, and has New File / New Folder buttons with inline naming. The Files tree and the Changes list are keyboard-navigable: ↑/↓ and Enter in both, ←/→ to fold in the tree, Space to stage or unstage in Changes; enabling **Configuration → Keyboard → Vim keys** adds `j`/`k`, `gg`/`G`, `h`/`l` and `o` in the tree and `j`/`k`, `gg`/`G`, `s`/`u` and `d` in Changes. The ⋯ menu also opens the workspace folder in any code editor installed on macOS, Windows or Linux (VS Code, Insiders, Cursor, Windsurf, Kiro, VSCodium, Zed, Sublime Text, Xcode, Visual Studio, Android Studio, IntelliJ IDEA, WebStorm, PyCharm, GoLand, RustRover, CLion, PhpStorm, Rider, Nova, BBEdit), found in the usual install folders, JetBrains Toolbox, Flatpak, Snap or the PATH.

The open tab names itself; a **Search files** field under the tabs opens the file finder, and in a repository a footer shows the branch (a click opens Branches) and what has changed (`±3`, or *clean*; a click opens Changes).

<details>
<summary><kbd>More</kbd> <strong>Tree, editors, changes, branches and file viewer</strong></summary>

The tree follows what the agent or another program creates or deletes, within a few seconds while it is shown, also in a folder without git.

<br>

**Show Ignored Files** applies to all open trees, is used by newly opened trees, and is remembered for future launches.

<br>

Right-click a row for Open, Open to the Side (⌘↵), Open in New Tab (⌥⌘↵), Open with Default App, Insert Path into the agent prompt (⌥↵), Copy Path (⌥⌘C) / Relative Path (⌥⇧⌘C), Reveal in Finder (⌥⌘R), Rename (F2), Duplicate, Cut / Copy / Paste (⌘X / ⌘C / ⌘V) and Move to Trash (⌘⌫). A click on a file opens it in the tab's preview pane (a pane too small to split opens it as a tab); clicking another file swaps it in place, and the ✕ at the right of the file header closes the pane (asking first when it has unsaved edits); beside it, one button opens the file with its default app and another reveals it in Finder (File Explorer on Windows, the file manager on Linux). Files open in a syntax-highlighted editor: ⌘S saves atomically, a dot marks unsaved edits, outside writes reload a clean buffer and ask (Reload / Keep mine) when you have unsaved edits, and closing a pane or tab with unsaved edits asks first. Markdown files open rendered, with an Edit · Split · Preview toggle in the file header; the preview follows unsaved edits live (relative images load from the file's folder) and the last choice is remembered for the session. ` ```mermaid ` blocks are drawn as diagrams in the app's light or dark theme, natively, without a browser, by a diagram renderer the app downloads the first time you ask for it (merman's CLI, ~20 MB, not part of the app); until then the preview shows them as source and offers the download. One that can't be drawn stays as source with the reason under it. A link to another Markdown file opens it in the same pane; other local files open in their default app. YAML front matter shows as a block at the top. Changes open as a read-only diff against HEAD, with a Split · Unified toggle in the file header. Files over 8 MB and diffs over 4 MB (lockfiles, generated files, data fixtures) show a notice with **Load anyway**, which reads and prepares them off the UI thread; content over 8 MB shows without syntax colors (a muted *Plain text* chip in the header says so), and nothing over 64 MB loads. **Changes** (after Tern): a commit box on top (the summary, with ✨ to have Gentle Shell write the message, and an optional description that grows as you write) whose button names what it commits (*Commit 2 files*, ⌘↵) or why it can't yet (*Nothing staged*), and whose menu holds Commit & Push, Amend last commit (the button then reads *Amend last commit*) and Generate message; ⌘↵ with an empty summary writes the message first. With nothing to commit the box steps aside, and **Amend last commit** under *Working tree clean* brings it back with the last commit's message. Under it, Staged, Unstaged and Untracked groups, in that order, each with its count: Staged stays when empty, quiet, with a *Stage files to commit them* hint; the others show only with files (grouped by folder with a folder tree per group, or as a list; the choice is remembered). The Staged header holds the list / by-folder switch and Stash at its end. Each file shows its type icon, name, folder, line counts and status letter (A, M, D, R, `?` untracked, `U` conflict); hovering a row, or moving the keyboard cursor onto it, swaps the line counts for Discard and Stage / Unstage, and hovering a group's header shows Stage all / Unstage all. Right-click a file for Open file, Stage / Unstage and Discard changes…; a click on a group's header folds it (until the app closes). "Generate message" asks your Gentle Shell (`--print --no-session --no-tools`) for a Conventional Commits message from the staged diff. A clean working tree with stashes offers **Show stashes**, which opens Branches with the Stashes section unfolded (clearing its filter). **Branches**: filterable branches, remotes, tags, stashes (apply / pop / drop; the Stashes section stays with 0 when there are none), worktrees and submodules; click a branch to check it out; the footer shows upstream and ↑ahead ↓behind. A branch checked out in another worktree shows that worktree's folder instead, and a click (or choosing it in ⌘K → Branches) opens an agent tab there rather than failing to switch. Worktrees lists every other worktree of the repository, the main one included (marked *main worktree*), from the main checkout or a linked one; Gentle Shell's review candidate views (`<git-common-dir>/gentle-ai/candidate-views/`) stay out. Each row shows the end of its folder's path (hover for all of it) and its *missing*, *prunable* and *locked* chips. Click one to open an agent tab in it; right-click to remove it: the dialog says how many modified and untracked files make git refuse, which ignored files (`.env`, `node_modules/`…) are deleted with the folder, and which open tabs work in it. Those tabs close first, asking as any close does about agents at work; cancelling there keeps the worktree. A worktree whose folder is gone opens no tab and says so; its menu forgets just that one. A locked worktree's menu shows the lock's reason and unlocks it. Right-click a branch → New worktree, or type a new branch name in the filter → New worktree “name” (from HEAD); either way it goes in `<repo>.worktrees/<branch>` next to the repository and opens an agent tab there.

**Review** (after Tern): the composer's `±` button (shown while the repository has changes) or `/gentle:changes` opens a review over the window: the selected file's diff on the left (Unified at first; Split · Unified and a wrap button in its header: Split wraps each side to its half until you turn wrapping off and scroll sideways), and the same Changes list, staging and commit box on the right. Clicking another file swaps the diff; it reloads when files come or go, and shows *Working tree clean* when nothing is left. "Open file" on a change closes the review and opens the file; Esc or the ✕ closes it.

</details>

---

### Git — The repository as a graph, and what you do with it

A pane beside your work (like a file preview: it splits the largest pane or takes the place of the tab's preview pane, and is restored with the workspace; ⌘K → Git, or the graph button in the sidebar's Branches tab) with the commits as a graph: each merged branch in its own colored lane, forking out of the merge and joining where it started, labeled with its name; branches, remote branches and tags as chips (✓ on HEAD's branch, a globe when the remote has it there too); HEAD as a ring and uncommitted changes as a dashed one above it. The toolbar fetches, pulls (fast-forward if possible, fast-forward only or rebase), pushes, makes a branch at HEAD, stashes, jumps to HEAD and filters the loaded commits.

<details>
<summary><kbd>More</kbd> <strong>Lanes, commits and actions</strong></summary>

<br>

Rows show the refs, the subject (merged-in commits dimmed), the author's picture (from GitHub or Gravatar, kept on disk; their initials until it arrives or when there is none) and name (a dot marks a co-author such as Claude), how long ago and the short SHA. Hover a row for its card: author and co-authors, full subject, hash, files changed with +/−, when and on which branch. The branch picker shows HEAD, every branch at once (All branches) or any local branch without checking it out; the first 200 commits load, and "Earlier history" loads 200 more. The filter keeps commits whose subject, author or refs contain the text, or whose hash starts with it. Pull and Push show how far HEAD is behind and ahead of its upstream; a branch without one is published on push.

Under the list, an activity strip shows a year as a grid of days, a column per week, shaded like GitHub's contribution graph; hover a day for its count. **This repo** counts the repository's commits on every branch (merges aside); **GitHub** shows your contribution calendar as your GitHub profile does (every repository, pull requests, issues and reviews). A narrow pane shows the most recent weeks that fit.

Click a commit for its details under the list: the whole message and the files it changed with +/−; click a file to open what that commit did to it, in a diff pane. Right-click a commit to copy its SHA or message, switch to a branch on it, check it out, start a branch or a tag there, cherry-pick it, revert it, reset the current branch to it (keeping the changes, or discarding them after a confirmation), edit HEAD's message, push or delete its tags, or open an agent tab that explains it. Names and messages are asked for in a bar under the toolbar (↵ confirms, Esc cancels). When a merge, rebase, cherry-pick or revert stops on a conflict, a banner says so with Continue and Abort. ⋯ also adds a remote, runs Git LFS checkout, pull, push and prune (when Git LFS is installed), opens a terminal in the repository or the repository in a code editor. Every action runs git where the folder's agents run, and the footer says what it's doing, then how it went (git's own message when it fails).

</details>

---

### Command palette (⌘K) — Every command, one keystroke away

Categories: All, Commands, Workspaces, Tabs (every tab of every workspace, by title or workspace), Files, Branches. Includes every Gentle Shell slash command and skill. ↑↓ move, ↵ runs, Tab or ←→ (while the search is empty) switch category, Esc closes. Gentle Shell commands whose screen only exists in the terminal open the app's own: `/gentle:usage` and `/gentle:stats` open Usage (Subscription / Local stats), `/gentle:agents` the Agents window and `/gentle:jobs` its Jobs tab, `/gentle:profiles` (no arguments) Profiles, `/gentle:commands` ⌘K, `/gentle:changes` Review. Shortcuts and the leader key are yours to change: **Open keymap file** edits `keymap.json` and **Reload keymap** applies it without restarting (see [Keymap file](integrations.md#keymap-file-sharedkeymaprs-gentle_corekeymap)); both also appear in **Configuration → Keyboard**, which shows the file's path and lists every action with its keys: search it, **Change** an action's keys by pressing the new ones (it tells you what those keys run now before saving), **Reset** it to its defaults or **Unbind** it; each change is written to `keymap.json` and applies at once. Below that list, a searchable reference shows the default shortcuts grouped by area, as the app binds them before `keymap.json` changes them. Opened with the keyboard on a browser card (the card or its page), it lists that card's **Maximize**, **Restore**, **Hide** and **Close browser card** first, whichever apply.

Each skill row, here and in the composer's `/` list, says where the skill comes from, as Gentle Shell reports it: the package it was installed from (`npm:pi-btw`, `git:github.com/owner/repo`) or the skills folder holding it (`~/.agents/skills`), with its scope (user or project), or the package a launch option loaded it from (`gentle-pi · loaded at launch`, Gentle Shell's own skills). A backend that does not report it shows **unknown source**; the app never guesses from the name. Long sources are shortened; hover for the whole text.

<details>
<summary><kbd>More</kbd> <strong>Categories and Gentle Shell commands</strong></summary>

<br>

`/gentle:customize` opens Configuration, `/history` searches the current tab's prompt history, `/gentle:persona` and `/gentle:status` open the corresponding settings, and bare permission and review-mode commands open their existing chips. Explicit RPC arguments keep their backend semantics. `/gentle:music` opens the existing native player (or its installation settings); explicit controls and mood text use the same gentle-stream client. Commands without a native implementation or RPC support are visible but disabled with a SOON label in both command menus. Internal transport commands and the terminal-only `/gentle:guide` and `/gentle:panel` are hidden. Double-click an agent tab to rename its session.

</details>

---

### Claude and Gemini by subscription — Two providers more

Before installing or signing in, read **Configuration → About → Gentle Shell GPUI → Use and privacy** or [how subscription agents handle your data](privacy.md#subscription-agents). Use your own account on the computer running the session. Your provider determines which models you can use, usage limits and any charges. API keys are billed separately. Check the models assigned to roles and reviews in **Profiles** too: each provider’s terms apply to the tasks it runs. We recommend using one Claude account at a time. Choose the appropriate work or personal account before signing in; don’t rotate accounts to bypass limits.

When the computer a session runs on has `claude` or `agy`, their models are listed with the rest: **Anthropic · subscription** and **Gemini · subscription**, apart from the Anthropic and Google models you pay by API key. Choose them in a tab's model picker or in a profile, for the orchestrator or for any role. Gentle Shell's reviews take Claude but not Antigravity, which can't start without its tools: a review's list shows its models disabled, with that reason. With Antigravity as the orchestrator, RDD (Gentle AI's code reviews) doesn't run, and the profile says so beside it. There is one kind of agent tab: the server runs it on Gentle Shell, your Claude or your Antigravity, whichever has the model, and a new tab starts with the orchestrator of the profile that counts in its folder.

Choosing a model of another of them goes on in the same tab and conversation. If the agent is working, the change waits: the picker shows both (**Opus → Fable**) and you can keep writing meanwhile. Your draft, attachments, queue, place in the conversation and permissions stay. If the change can't be done, the tab says why and keeps the model it had. If you choose another one first, that one counts.

It uses your own program and your own sign-in. When either is missing, the tab says so, shows the command for the system that session runs on (macOS, Linux or Windows) and **Open a terminal** types it there for you to run.

Right after the server starts, these models can take a few seconds to come. Meanwhile the tab's model picker says **Loading more models…** under the list, and the phone says it beside the count, in a profile's list too (**8 models · loading more…**). It goes by itself when they come or can't be listed.

If the program is there but its models can't be listed, the tab's model picker says why under the provider's name, after the other models. When you aren't signed in, it says so with a **Sign in** button, which opens [Providers](#providers---sign-in-once-from-the-app) and starts that sign-in on the computer the session runs on. The models come in a few seconds, with nothing to restart. A tab that stopped because its program isn't there or isn't signed in has the same button, **Install** or **Sign in**: when it's done, send your message again.

A project can bring its own Claude or Antigravity settings, which can run commands on your computer. In a folder that Gentle Shell doesn't have as trusted, the tab asks before using them: **Trust** or **Don't trust** in Claude, **Trust and open** or **Don't open** in Antigravity.

They have Gentle Shell's own tools for working with you, and you see and answer them as in any other tab, also from the Command center and the phone:

- **Surfaces and designs.** Diagrams, tables, forms, reviews and the rest of `gentle_ui`, and the Gentle Design canvas, which the agent opens. Agent UI (Configuration) counts here too.
- **Questions.** The agent asks you with options to choose from, or you type your answer. When a question isn't needed any more, it closes by itself.
- **Roles.** The agent gives tasks to your profile's roles (see Agents of other providers). One that ends after the turn shows its result as a card and the agent goes on with it. If you stopped the turn, it hears of it with your next message.
- **Memory.** Both use your Engram. In the app's sessions Claude's own memory is off, also when a project's settings turn it on, and Claude looks in Engram for what it needs, when it needs it. For this, Gentle AI adds Engram's own plugin for Claude to these sessions, which also saves your prompts in Engram. It needs the network the first time, and `jq` and `curl` on this computer. Without them, Claude still uses Engram, but your prompts aren't saved. If Engram fails, the session starts without it. Roles have none of this. Your Claude outside the app doesn't change. If this computer has none, Gentle AI installs it by itself when a session first needs it, and your first messages wait until it's done. If it can't, the tab says why. On a Mac this needs Homebrew.

These tools don't ask for permission: they only show you something, ask you or write in the project's `design` folder, and a role asks for whatever it does. If `design` is a link to another folder, they follow it and write there, also outside the project; a design inside it that links out of that folder is refused. Reading, saving and updating memories doesn't ask either. Deleting, joining or judging them does. Where Antigravity loads settings from the project's folders, it asks for all of them, because those settings could have put another program under Engram's name.

Take your time with a review or a question: after two and a half minutes the agent is told to go on waiting. Your answer also reaches it when its turn ended meanwhile, and it goes on with it by itself. If you answered and stopped the turn before the agent went on, it usually hears it with your next message. A review stays open when you stop the turn: what you decide after that starts a new one. In the app, a surface says **Sent** once your answer was taken. If it wasn't, it says why and you can retry. The phone shows an answer as sent also when the agent had changed that surface meanwhile. The surfaces, designs and questions come from the Gentle Shell on your computer. On a busy computer, an Antigravity tab may have them only from your second message after it opens. If they can't start, the tab says why, the rest works, and your next messages try again, up to three times. A phone you open while the agent already waits for a review shows it once those two and a half minutes pass; one that was open shows it at once.

**Independent sessions.** With a Gentle Shell that supports native peers, you can ask Claude or Antigravity to find another active session in the same local agent home and workspace, read its published metadata or send it a message. For example, ask Claude to have the other tab review a change. The other tab stays independent: an idle agent starts a turn, and a busy one gets the message after its turn. The Command center shows the exchange. Acceptance isn't a reply, and a message from another agent isn't your approval.

`!` commands run in their tabs too, and what they said goes to the agent with your next message (`!!` keeps it from the agent). A new session of theirs starts in Gentle Shell's default permission mode; one you already had keeps its own. What only Gentle Shell has isn't shown while a tab runs on one of them: review mode, fork, clone, export, `/gentle:*` (except `/gentle:design`) and automatic titles. **Use in this session** works in every tab. Their models aren't listed where agents run in WSL or a container: these agents run on the computer itself.

<details>
<summary><kbd>More</kbd> <strong>Known limits of Claude and Antigravity</strong></summary>

<br>

- **A plugin of Gentle Shell whose provider is called `claude-code` or `antigravity`**, as some bridges to Antigravity do: its models aren't offered in the app, where those names are your own `claude` and `agy`, installed or not.
- **In a terminal**, Gentle Shell doesn't have these providers: a default profile that uses them for its orchestrator doesn't work there.
- **A folder you don't trust.** Claude works without the project's settings, `CLAUDE.local.md` and the `CLAUDE.md` of the folders above. Antigravity doesn't start, as it can't leave them out, and asks again next time. No screen changes the answer you gave for Claude yet.
- **Antigravity** doesn't say what a turn cost, can't stop only one of its own subagents, and ends the turn without a word when you deny something. In a project inside the system's temporary folder it writes files without asking, in any mode. Its cards of read files can be empty. Recent versions (seen in 1.6.5) list folders and search only with commands: a role that can't run commands reads just the files it is told about or finds named in others, and is asked to say what it couldn't see. It has no mode that never asks, so in Super YOLO the app answers for you, except for an MCP tool that the project's Antigravity settings could replace.
- **A role keeps the permission mode it started with**, also when you lower the tab's: the new one is for those that start later. One that may run commands can write files with a command, which you approve except in Super YOLO, and Claude runs a few that only read, such as `cat`, without asking. In a Gentle Shell role, **Allow for this session** stops asking about that tool while the role runs; the rest still asks.
- **Stop** ends the session when Claude or Antigravity hasn't stopped its turn after 2 minutes. What was said is kept.
- **Plan limits** show in a Claude tab once Claude tells them, which it does as it answers, and only the windows it tells: 5 hours, week or both. An Antigravity tab asks for its own as it starts and after each turn, from the version of `agy` that has `/usage` (seen in 1.6.4), without using the model or leaving anything in the conversation. They are one for the Gemini models and one for the Claude and GPT ones: the chip's percent is the most used of both, whatever the tab's model, and its card says whose each window is. Usage shows them too, as the tab had them when it was opened or refreshed.
- **A change of model or profile that waits** is lost if the session starts again or its server stops meanwhile: choose it again.
- **Network folders** that can't lock files don't start roles that write.
- **From the phone**, an answer given while the machine takes over 30 seconds to reply shows that it did not answer, but it may have arrived. `/resume` of another machine can list a conversation of another folder that it can't open.

</details>

### Sessions (⌘⇧O) — Pick up any conversation

Resume previous conversations for this project or any project. Picking one never replaces the conversation you are in or closes a tab: it opens in a new tab, or in the current one while nothing was said there yet, and one that is already open brings its tab to the front, in whichever workspace it is. Sessions from another project always open in a new tab. Hover a row to rename it (✎, Enter saves, Esc cancels) or move it to the Trash (after a confirmation that names it); both work like the terminal's `/resume`, so Gentle Shell sees the same names and sessions. A session open in a tab, or running in another Gentle Shell, is not deleted until that tab or Gentle Shell is closed. Conversations with Claude and Antigravity on this computer are listed with the rest and go on where they were. ⌘N (Ctrl+N elsewhere) or the palette's **New session** starts a new session in a new agent tab of the same workspace, as ⌘T does, and never replaces the conversation you are in; the screen's **New session** button and `/new` start one in the active tab. **Continue last session** (in the command palette, and in a workspace row's **+** menu) opens the newest session of that workspace's folder that no tab already shows, in a new agent tab; when none is left it says so and changes nothing. With a Gentle Shell newer than 4.8 (its `main`), the active agent tab's Shell lists them itself (`list_sessions`, 50 at a time with **Load older sessions**) and, while nothing was said in that tab, opens one by id in it (`switch_session`); 4.8 and older keep reading the session files. On the phone, `/resume` in a session's composer lists its folder's conversations and opens the one you pick in that session, and `/reload` restarts its agent with the same conversation; both wait for you to try again if the agent is working.

---

### Instances — What agents open, out of your way

What agents open (dev-server pages, `gentle-open`, the design canvas, emulators and simulators they boot) never pops up over your work: a circle in the title bar counts them, its badge colored by the one that most needs a look (red error, gold booting or waiting, green ready).

<details>
<summary><kbd>More</kbd> <strong>The instance tray</strong></summary>

<br>

Click it for the list: each row shows the device or page, the agent tab that opened it, its status and, for devices, the last command the agent ran on it (`adb shell input tap …`, `simctl openurl …`, `maestro test …`). Click a row to open its card, the eye to show or hide it, ⏻ to stop a device or × to close a page; Hide all puts every card back. A hidden page has no web view (and no web process) until you open it, and loads afresh then.

</details>

---

### Notifications (🔔) — One inbox for extension notices

Extension notices go to a notification center instead of piling up as toasts; only a failure the extension cannot get past still toasts (and stays here too). Warnings and informational messages reach neither a toast nor the bell: what a running command reports stays in its result card, and a usage limit in its chip. The badge counts unread notices, repeats from the same session collapse into `×N` (the same message from two sessions stays two entries), and clicking a notice jumps to the session that raised it, across workspaces and tabs. A notice whose pane was closed, or whose pane now shows another session (after `/new`, `/clone` or opening a saved session there), says so on its row and when clicked instead of opening something else.

<p align="right"><a href="#top">Back to top ↑</a></p>

<p align="center">
  <img src="assets/brand/terminal-divider.svg" width="480" alt="">
</p>

<a id="the-conversation"></a>

## The conversation

**Reading a long conversation.** In Workspace and Machines, scroll up to load older messages and down to return to newer ones, including after `/resume`. Desktop keeps a few pages at a time. A large message can span several fragments. If a page fails, click the retry notice. With an older server or unavailable temporary storage, a very long conversation may show only its latest messages. Notices and commands' output stay after the message they followed, and go once that message is no longer loaded. This affects the view, not the saved conversation or the agent's context.

### Start screen — The rose, written in

Gentle Shell's rose and pixel wordmark, written in like the terminal intro. It follows `banner.json` (`showRose`, `showTextLogo`, `color`).

---

### Conversation — Streaming answers and live tool cards

While the agent works, its steps and the short notes it writes between them show as one line whose title changes as the work moves on (its own words, or the tool at work: "Reading view.rs"), with the turn's time. Once done the line sums them up ("Read 2 files · Ran 1 command"), over the answer. Click it, at any moment, to see every step and note. Failed steps, pictures, panels and long answers always stay in view.

Streaming Markdown, collapsible thinking, and tool cards (`Edit path +12 −3`, `Bash …`) with live output. ` ```mermaid ` blocks in an answer are drawn as diagrams (with the same on-demand diagram renderer as the file preview; until it is installed, the block shows as code with an Install button under it). A subagent run's line opens the Agents panel on that helper. Helper answers (`gentle-agents.result`) appear as Markdown cards titled with the agent and its status; background job notices show their label, exit code and output tail; Gentle Shell's review preflight, exploration budget and verification reminders get named cards.

<details>
<summary><kbd>More</kbd> <strong>Cards, copy and the message rail</strong></summary>

<br>

A slash command's text output appears as one result card. Hover an answer, or a message you sent, for Copy; the text of both can also be selected with the mouse and copied with ⌘C (Ctrl+C or Ctrl+Insert elsewhere), even while you type in the prompt, or with Copy when you right-click a selection in an answer; a toast says it reached the clipboard. Right-click a link in an answer for **Copy link address**, which copies where it points rather than its label, without opening it; a click still opens it. When the conversation is longer than the pane, a rail on the right edge (on the left, as a ruler of fine ticks, while the task list shows as a Panel) marks every message you sent, placed by the heights it has seen (rows not shown yet count as the average), and shows a scroll thumb while you scroll or point at it (the one you are reading highlighted, its first line on hover); click a mark to glide to it, and a ↓ button glides back to the latest output. Both hide when everything fits.

</details>

---

### Composer — Steer, stop and run commands

Enter sends; a message that is too large, refused, or lost with the connection comes back to the composer with a notice, ahead of anything you typed meanwhile, and is never sent again on its own. While the agent runs, Enter steers it and ⌘. (Ctrl+. elsewhere), the Stop button or Esc twice stops it ("stopping…" shows until the turn ends; the conversation and your draft stay). Messages you queued while it ran show one line each above the activity line; click one to edit it without stopping the turn: it moves into the composer, ahead of your draft, and the others stay queued in their order (if it was already sent meanwhile, a notice says so and nothing changes; if the turn ended meanwhile, all of them wait in the composer, unsent). Pi hands back queued text only, so images queued with them are dropped (an `[Image #N]` in the text comes back as `🖼 #N`); Enter sends nothing while the edit is on its way, so your draft stays in the composer. Queued messages (several are joined, a blank line apart): **Send now** beside the queue count (↑ in narrow panes) or Esc twice stops the turn and sends the queued text as your next message, without images; ⌘. and the Stop button put them back in the composer, ahead of your draft, unsent, as they do when the stop fails. The first Esc only shows "Press Esc again to stop" above the composer, and a second within 700 ms stops; any other key, holding the key or letting the 700 ms pass starts over. Esc closes what is open first (the `/` menu, the model picker, the Agents panel, a dialog, an expanded surface) and that press never arms the stop, and an Esc right after one that closed something doesn't stop. `!cmd` / `!!cmd` run shell commands; the Stop button, Esc twice and ⌘. stop a running one too (`abort_bash`). Type `@` in a sentence to find files under the tab's working folder. Use ↑/↓ to highlight a file and Tab or Enter to insert its relative `@path` without sending. When typing a path directly, Tab also completes directory prefixes (for example, `@sr` → `@src/`). To attach a tile instead, drag the file onto the tab.

Ctrl+C also stops a running turn or `!command` at once, as ⌘. does, and never sends anything to the agent; pressed twice within 700 ms while the agent is idle it closes the pane, as ⌘W and a terminal's double Ctrl+C do: the first press shows "Press ⌃C again to close" above the composer. A press that stops something never arms the close, any other key in between starts over, holding the key doesn't count, and closing still asks first when the agent waits for your answer. Off macOS, where Ctrl+C also copies, it copies while text is selected (in the composer, a dialog's field, the prompt history or model search, or the conversation) and only counts as a press otherwise; there Ctrl+Insert and Shift+Insert also copy and paste in text fields, and never count as a press.

`/` lists commands. Use ↑/↓ to highlight one. Tab completes its name without running it; Enter on a screen command such as `/gentle:profiles` opens the screen immediately. Enter on a skill inserts its reference in the theme's accent color and leaves the cursor ready for instructions; nothing is sent until you submit the prompt. Esc dismisses the list. When the app matches a live skill expansion to a command sent while idle, the skill body starts collapsed and your instructions remain visible. Click the name to show or hide the body. Copy and live recall use the original command. Resumed, queued, pasted and otherwise unconfirmed messages are treated as ordinary text. The commands include Pi's built-ins: `/compact [what to keep]`, `/name <title>`, `/copy`, `/export [path]` (HTML) and `/reload` (restarts the backend and resumes the conversation). Pi's own screens open natively, from the composer or ⌘K: `/resume` opens Sessions for the tab's folder, to go back to an earlier conversation; `/session` shows this conversation's information and statistics; `/fork` picks one of your earlier messages to fork from; `/model` and `/thinking` open their pickers; `/settings` opens Configuration, `/hotkeys` its Keyboard page and `/changelog` the release notes; `/login` and `/logout` open Providers; `/bug` prepares a bug report you copy and file yourself. `/exit` and `/quit` close the agent's tab, as its × does: the window asks the workspace to close it (asking first when the agent waits for your answer), the session ends with the same undo window as the ×, and the conversation file stays for Sessions. In a tab split into several panes, it closes the agent's own pane. Plain `exit` without the slash is a prompt for the agent.

↑ on the composer's first line brings back the prompts you sent before, newest first, as in Gentle Shell's terminal (a resumed conversation's prompts included); ↓ on its last line walks back to the newest and then to what you were writing. A recalled prompt is only put in the composer, never sent. Inside a multi-line prompt the arrows move the cursor as usual, and while attachments or long pastes are in the composer they stay out of it.

The composer comes in five input styles, in **Configuration → Appearance → Composer**, for every tab at once: **Card** (a floating card with its controls inside, folder and branch below), **Bar** (docked across the pane on a hairline: flat model and effort chips, the folder and branch in one row under the text, a ↵ keycap or a **Stop · esc** button at its end), **Prompt** (a framed `❯` line in the code font over a terminal status strip along the pane's bottom edge: the rose, model, effort, folder, branch, cost and `↵ send` / `esc stop` in segments), **Pill** (one rounded pill with attach, text and send on the same line) and **Soft** (a soft rounded box: the text on top, then a row with a round **+**, the model and a filled send button; folder and branch below).

Beside it, **Conversation width** keeps the conversation and the composer in a centered **Reading** column (the default) or lets them take the **Full** pane, less a small margin: opening a side panel narrows them and closing it gives the room back; the text size stays the same. Saved as `chatWidth`.

On **Configuration → Appearance → Workspace** these choices, the task list's looks below and the window's **Tabs** and **Navigator style** are drawn as small miniatures in the active theme, so you compare them without leaving Configuration: each input style as a composer at the foot of a conversation, each width and each task list in a miniature agent pane with the composer you use, tabs and navigator as a miniature window like the layout presets. The chosen one is raised and checked; a click applies another, and so does Enter or Space after the arrows move the focus through them (the focused tile shows a petal outline). The line under a group describes the option under the pointer or the focus, with **Click or Enter to apply** until it's chosen. The setting written is the same as before. In a narrower Configuration the grids first show fewer per row (5 → 3 input styles, 4 → 2 task lists), then turn back into the plain segmented controls, with a note to widen Configuration; widening brings the miniatures back, and nothing saved changes.

<details>
<summary><kbd>More</kbd> <strong>Slash commands, context and effort</strong></summary>

<br>

Click the context percentage to compact now or turn auto-compaction on or off. For reasoning models, the effort chip (the level's icon and name) opens a slider in Gentle Shell's rose gradient with one stop per level the model accepts (`get_available_thinking_levels`: off … high, and xhigh / max where supported): click, drag or pick a label; the card says what the level costs, and the icon follows the level (moon, feather, leaf, lightbulb, atom, bolt, flame; never a brain, which is Engram's). Every level plays its own surge over the window, and each one builds on the level below until max: minimal and low send a pixel comet along a quarter and half of the window's edge; medium runs the whole lap and the edge flares; high adds energy spiralling into a glowing core while the window trembles; xhigh trembles harder and hatches the core with a flash, a shockwave and a shower of sparks; max (about 4 seconds) goes all the way: one last jolt and Gentle Shell's pixel rose bursts out with a rebound. Off plays nothing. Shows model, effort, plan usage (a chip after the effort picker), context %, cost, the ODD phase (`✿ exploring…`), extension statuses, queued messages and running jobs.

Under the slider, **Thinking in the chat** shows or hides the model's thinking in every tab, live and finished (what it thought between steps is inside their line, a click away); it only changes what you see, never the effort the model gets. Saved in the app's `settings.json` (`hideThinking`).

</details>

---

### Dictation — Talk instead of typing

In native Claude Code and Antigravity chats, you can dictate when another open session on this computer offers voice and is free. The microphone uses that session, but your words go only to the draft where you started. Esc cancels the recording and keeps what you typed.

The composer's microphone button, or Ctrl+Shift+Space, writes what you say in your draft; nothing is sent on its own, and the speech is recognized on your computer. **Configuration → Devices → Dictation** chooses the microphone (the system's default otherwise), tests it with a live level that saves nothing, and keeps up to 100 names and terms to write exactly as you list them. If the microphone you chose is not connected, dictation says so instead of recording from another one. The page needs a Gentle Shell that offers these settings.

---

### Attachments — Files, images and long pastes

Attach files and images with 📎, by pasting (screenshots or copied files), by dragging them from the sidebar's file tree, or by dropping them anywhere on the agent tab: while a file is dragged over it, the tab veils itself (inbox icon and "Drop files here"). Images go to the agent with the prompt: PNG, JPEG, GIF and WebP as they are; BMP and TIFF (what Windows' Snipping Tool and Print Screen copy) are converted to PNG. Any other file goes by path, and the agent reads it with its own tools. Folders are refused.

<details>
<summary><kbd>More</kbd> <strong>Formats, file tiles and paste chips</strong></summary>

<br>

Attaching types nothing into the composer: each attachment waits as a tile, and every tile in a strip is the same size, images and files alike, on the same rows. An image is a numbered thumbnail (`#1`, `#2`… in the order they are sent, so you can write "in image 2"); a file is a tile with its glyph and its extension in short caps (`PDF`, `TXT`), its name along the bottom (a long one is cut in the middle, so the extension stays readable) and its path and size on hover. Remove either with its ×. Attaching the same file twice keeps one tile, except in a tab of another machine: there each time makes another copy, with its own tile (an image still shows once). Images over 20 MB are refused. A file dragged from Finder or from the sidebar's file tree can be let go anywhere on the agent tab — the veil says so — and a drag that ends somewhere else, or a cancelled one, attaches nothing. Files on this computer are not copied: the prompt names them after your text (`Attached files:` and one path per line), relative to the agent's folder when inside it and absolute otherwise, and as the agent's backend reads them (in WSL, `C:\Users\x\a.pdf` is `/mnt/c/Users/x/a.pdf`). In a tab of another machine, a file you drop, paste or pick is copied to that machine, up to 15 MB each, and the prompt names the copy by its path there and the machine (`/…/report.pdf (on studio)`), as its tile does on hover. Until the copy ends, Enter sends nothing in that conversation and says that a file is still uploading; a file that can't be copied, or whose machine doesn't answer in 2 minutes, is refused, with a warning naming it. If the tab goes on to another conversation meanwhile, so is all of that drop, images too. In the conversation the sent message shows each file as the same kind of tile as the images beside it (its glyph, its extension in short caps, its name; the whole path on hover), so the `Attached files:` list stays between you and the agent and out of the bubble's text — copying the message, the scroll rail's preview and the session's title show only what you typed, and ↑ recalls it the same way. A file you delete after attaching it stops the send, with a warning naming it (checked off the interface thread, so a mount that stops answering doesn't freeze the window), and a path whose own line in that list would carry a control character or a Unicode line break (or one that isn't valid UTF-8) can't go in it, so it is refused when you attach it: a folder above the file with one of those isn't a problem, since the list names the file relative to the agent's folder. Models without image input refuse images, and `!cmd` shell commands refuse any attachment, with a warning. Messages sent before this change still show their `[Image #N]` as 🖼 `#N`. A long paste (6 lines or more, or 800 characters or more) doesn't flood the composer: it becomes a 📄 `#N` chip where it was pasted and a card showing the start of the text, `#N` and its line count. Remove the card or delete the chip to drop it; the agent receives the full text in its place. In the conversation, a long message you sent shows its first lines and "N more lines" to unfold it.

</details>

---

### Session chips — What the session tracks, above the composer

As in Tern, what a session tracks sits in chips over the composer instead of a side panel, so every pane keeps its full width: **Helpers 1/3** (each subagent's status, task and last step, the last launched first, with a button to the full Agents window; click a helper to see its activity, in the docked Agents panel when it is open, else in the Agents window's Activity tab), background **Jobs** right after it while the session has any (the label is how many run, in accent while one does; the card lists them newest first with their status (running, done, or failed with its exit code) and how long they ran; click one to open its output in the Agents window's Jobs tab) and extension widgets. Both cards also take ↑/↓ and Enter. The row only spells out what needs you: extension statuses fold into one ⓘ (their text in its tooltip), plan limits show once one runs high, and Normal permissions and Review on are an icon each (any other mode keeps its name and tint). A context ring in the composer shows usage; hover for an overview or click for details and compaction controls. Under the composer, the folder shows by name (the full path in its tooltip), and what the session spent opens the last response's tokens; the key hints show until the first message.

<details>
<summary><kbd>More</kbd> <strong>Jobs, helpers and the Todos island</strong></summary>

<br>

Click a chip for its card. The task list is a Dynamic-Island-style pill at the top of the conversation: when a session has tasks, **Todos 2/7** appears there with a small progress equalizer. Click it to unfold the task list downward over the conversation, then click again to fold it; the list shows each task's status (done, in progress, pending, blocked, dropped) and note. Folded it covers no message: it sits in the margin beside them, and where the pane has none the conversation starts under it. The unfolded list goes over the chat, so opening it moves nothing, and nothing is added around the composer. While a generative UI surface is expanded the island steps aside, and Esc takes you back to the conversation.

**Configuration → Appearance → Language** picks the language of the app's own text, saved as `interfaceLanguage`: **English** (the default) and **Español**, each named in its own language. English is also the fallback, so a text a language is missing is drawn in English instead of being left blank. The choice covers the app's own menus, settings, buttons, tooltips and status messages; the language you write to agents in does not change. The permission and “Trust this folder?” cards of Claude and Antigravity follow it too, in the tab and in the Command center; on the phone they follow the phone's own language. This first release brings the setting and the localization layer, and the screens are translated area by area, so expect English around the translated text until they land.

**Configuration → Appearance → Task list** chooses where the list shows (saved as `todoStyle`): **Island** (the default, above); **Chip**, beside the model and effort, whose card opens above the composer; **Line**, a progress line along the conversation's top edge, one segment per task colored by status, with the current task under it, which unfolds the list below; **Panel**, a column beside the conversation, always open, that also lists the session's helpers (subagents) and background jobs, whose chips over the composer step aside while it shows; each is a card, a long task list folds what is done into one row and shows the open tasks, helpers and jobs show four each, with **Show all** or **Show N more** for the rest, and a click on a helper opens its activity (in the docked Agents panel when it is open, as the Helpers card does) and a click on a job its output in the Agents window's Jobs tab (an island where the pane can't spare 292 px next to a 480 px conversation; on a wide pane it floats in the margin of the **Reading**-width conversation, and at **Full** width it always keeps its own column so it never covers a message); **Card**, a card above the composer with the current task and its neighbours and **+N more** for the rest; **Corner**, a small widget with a progress ring, the current task and the next one, which unfolds on a click and moves to the nearest corner when dragged (saved as `todoCorner`); **Drawer**, a ring by Engram and the review that pops when a task finishes and breathes amber while one is blocked, and raises the list from behind the composer, its rows rising one after another; and **Board**, a board above the composer with the tasks, steps, helpers, background jobs and changed files. In every look a task that finishes draws its check in and strikes its title from left to right. Two switches go with it: **Progress on tab** (`todoTabProgress`) puts a progress ring on the agent's tab in the title bar, the sidebar and the icon rail, its tooltip listing the tasks; **Task notices** (`todoToasts`) keeps blocked tasks in the list without a notice. When a task finishes, a click on its notice takes you to that agent (its workspace, tab and pane, even from another workspace) and leaves the list as it was. A click on any other notice an agent raises takes you to that agent too.

</details>

---

### Changed in this session — The files this session touched

A chip over the composer, with a Gentle Shell newer than 4.8.0: the files the agent's session changed (its repository and its helpers' worktrees) with `+`/`−` counts; click one for its diff in the app's diff viewer. Refreshed at each turn end. Files › Changes stays the repository's own Git view. Hidden on 4.8.0.

---

### Sounds — Gentle Shell's tones, when you want them

App tabs follow Gentle Shell's `notifications.json` (the file `/gentle:customize` edits in the terminal; Configuration › Notifications). Off by default. When on, a finished turn, a question for you, or context ≥ 90% plays Gentle Shell's tones (macOS `afplay`, Windows PowerShell `SoundPlayer`, Linux `paplay` / `pw-play` / `aplay` when installed, otherwise silent) and bounces the Dock or flashes the taskbar while the app is in the background.

<p align="right"><a href="#top">Back to top ↑</a></p>

<p align="center">
  <img src="assets/brand/terminal-divider.svg" width="480" alt="">
</p>

<a id="generative-ui"></a>

## Generative UI

### Diagrams — Plan a system on a live canvas

Not only a chat: when you plan an architecture, a data flow or anything with many interacting parts, the agent can show an interactive diagram right in the conversation (its `gentle_ui` tool, from a Pi extension the app ships and loads into every agent tab). It is drawn in the style of Eraser's diagrams: each part tinted in its own color with an icon badge, groups as colored containers with a label tag, and right-angled connections with rounded corners; the agent picks a color (blue, green, yellow, red, purple, teal, pink, gold, gray) and an icon per part, or each kind brings its own, all in your theme's tones.

<details>
<summary><kbd>More</kbd> <strong>Canvas, editing and layout</strong></summary>

<br>

Services, databases, queues, caches, clients and external systems in groups, with sync, async, data and dependency connections, laid out automatically with few crossings, on a React Flow–style canvas: dotted grid, node cards with handles, flowing async and data edges, zoom controls with a lock and a minimap. Pan, zoom (⌘/Ctrl-scroll, pinch, + − fit), select a part for its details, shift-drag to select several, drag nodes (into or out of groups), double-click to rename, drag from a handle to connect, edit a node's kind, status, group, tech and description, create, rename and ungroup groups, flip the direction, delete, add nodes, undo and redo; your edits pile up as "N changes" until you Send to agent (with an optional note), and the agent sees them as a list ("moved Cache next to API", "connected API → Queue") with the full diagram. If the agent can't take them (it changed the diagram meanwhile), the card says why and keeps them for Retry. "Ask about this" puts the selected part in the composer, and Expand gives the diagram the conversation's whole space. When the agent updates it, the changes ease in and your view stays where you left it.

</details>

---

### Tables, forms, checklists, boards and charts — Native panels when text isn't enough

The same `gentle_ui` tool shows native panels when they fit better than a diagram: a table you sort, filter, select rows in and (when the agent allows it) edit, whose long text wraps whole once you expand it; a form whose answers go to the agent at once when you submit, then stay read-only until it asks again; a checklist you check off, rename, add to, indent and reorder by dragging; a kanban board whose cards you drag between columns, add and edit; and bar, line, area, pie, donut and scatter charts with values on hover and "Ask about this" on a click.

<details>
<summary><kbd>More</kbd> <strong>What each panel does</strong></summary>

<br>

Edits pile up as "N changes" until you Send to agent and, like the diagram's, stay for Retry if the agent can't take them; everything animates gently and stays still with reduced motion.

</details>

---

### Run plans, subagent boards and live panels — Panels that drive the agent

Panels can drive the agent and stay current. Turn a checklist into a run plan: skip or reorder steps, press Run or Run next, and the agent does the next step and reports each one back (running, done, failed). Drag a card into a board's "start" column and the agent dispatches a subagent for it; the card then shows that subagent's live status, step and cost, with Stop.

<details>
<summary><kbd>More</kbd> <strong>Run plans, boards and live data</strong></summary>

<br>

Tables, charts and checklists can be live, filled by the app from the session's jobs, subagents or todo list, the folder's git status or log, or a command the agent proposes (it runs only after you allow it on the card, every few seconds while the card is on screen); "Live · updated 5 s ago" with Pause. The Todos island can show the agent's todo list as a checklist.

</details>

---

### Change review — Accept or reject each hunk

Before writing a large or risky change (or every change, when you ask for review mode), the agent can show it as a review (`gentle_ui` kind `review`): its files and hunks in the app's diff viewer, with syntax colors. Accept, reject or comment each hunk (or a whole file, or everything) by clicking or with j/k, a/r, c; "5 of 9 hunks decided" tracks it, and Send decisions tells the agent exactly which hunks to apply and which comments to address.

<details>
<summary><kbd>More</kbd> <strong>How a review works</strong></summary>

<br>

The agent writes only what you accepted and the card then marks those hunks Applied. It can also wait for your decisions within the same turn.

</details>

---

### Sequence diagrams, data models, state machines and timelines — Four more kinds on the canvas

Four more `gentle_ui` kinds on the diagram's canvas (pan, zoom, fit, minimap): sequence diagrams whose participants and messages you reorder by dragging, add messages to by dragging from one lifeline to another and retype (sync, async, return); data models (ERD) the agent derives from your migrations or ORM models, with keys, crow's-foot relations you draw by dragging between columns, and tables you move, rename and add columns to; state machines with the current state highlighted, edited like a diagram; and Gantt timelines with a date axis and a today line, whose bars you drag to move or resize, link into dependencies and see the critical path and late tasks of.

<details>
<summary><kbd>More</kbd> <strong>What each kind does</strong></summary>

<br>

Edits go to the agent like the panels'.

</details>

---

### HTML pages — Custom visuals, sandboxed

For a custom interactive visual (a simulation, a calculator, a quick prototype) the agent can write a page (`gentle_ui` kind `html`). It appears as a card in the conversation; Open runs it in place of the conversation, themed like the app, in an isolated web view: no network unless the agent declares the origins (the card says which), no access to your files or the app.

<details>
<summary><kbd>More</kbd> <strong>Isolation and messaging</strong></summary>

<br>

What you do there can message the agent, share context it reads on its next turn, or ask to open a link (you confirm; it opens in the in-app browser). The page speaks the MCP Apps protocol, so it also works in other MCP Apps hosts.

</details>

---

### Code links, pinning, export and templates — From the panel back to the code

Items the agent shows that are code (diagram nodes, data-model tables, table rows, checklist items, kanban cards) link to it: click `file.rs:42` to open it in the file viewer at that line, or right-click to open it in your editor; missing files show muted.

<details>
<summary><kbd>More</kbd> <strong>Links, pinning, export and templates</strong></summary>

<br>

Pin any surface to a side panel of the tab so it stays in sight while you scroll, with the agent's updates arriving live (several pinned show as tabs, and they come back when you reopen the conversation). Export a diagram as Mermaid or SVG, a sequence diagram, data model, state machine or timeline as Mermaid, a table as Markdown or CSV, a checklist or board as Markdown, a chart as PNG or CSV, a form's answers as JSON, a page as HTML or a change review as a patch: copy it, save it (into the project's `docs/` by default) or ask the agent to add it to the docs. Save any surface as a template and insert it into another conversation with `/ui-template`.

</details>

---

### Agent UI setting — When the agent reaches for a panel

The agent reaches for these surfaces on its own when one clearly beats a text answer (Proactive, the default): a diagram when it explains or proposes a system with four or more interacting parts, a run-plan checklist for a plan of four or more steps it will carry out, a table to compare three or more options, one form when it needs two or more decisions from you, a chart for numbers, and sequence diagrams, data models, state machines and timelines where they fit.

In YOLO and Super YOLO, the agent is told to open a new review only when you explicitly ask for a review or review mode. In other permission modes, it offers a review before multi-file or risky edits when that’s clearer than text. Switching permission modes doesn’t cancel an open review: the agent must still honor your decisions, update the review and get any required consent.

<details>
<summary><kbd>More</kbd> <strong>Proactive, When asked and Off</strong></summary>

<br>

Never for short answers, small edits or when you want text only; an open surface is updated rather than shown again, and at most one new one per reply. Configuration → Agent UI switches between Proactive, **When asked** (only when you ask for one) and **Off** (the agent has no `gentle_ui` tool; surfaces already shown stay and Insert UI template still works). Every open tab follows a change from its next turn; saved in the app's `settings.json` (`genuiMode`).

</details>

<p align="right"><a href="#top">Back to top ↑</a></p>

<p align="center">
  <img src="assets/brand/terminal-divider.svg" width="480" alt="">
</p>

<a id="agents-and-control"></a>

## Agents and control

### Agents of other providers — Your Claude and Antigravity as roles of Gentle Shell

A role of your profile can run in your own Claude or Antigravity, whatever model the orchestrator has, and the other way round. A Gentle Shell orchestrator gets `run_agent`, `wait_agent` and `cancel_agent` for it, and one that it gives to Gentle Shell's own `subagent_run` is sent there instead. A Claude orchestrator has them too, and is told to explore, write and check through `run_agent`, with the models you chose for those roles, instead of through subagents of its own. It uses its own for a role without a model, and when `run_agent` isn't there or fails, which it tells you. Claude and Antigravity orchestrators also follow your profile's **Controlled Engineering** and **Full delegation** from your next message, and the roles that write or check have Controlled Engineering's rules. They use your programs and sign-ins, in the folder of the tab and with its permission mode, and what needs your approval is asked in the tab. A role runs in the mode of its tab, whether it can edit files or not, and has only its own tools in any of them: in Super YOLO it asks nothing about them, except, in Antigravity, those of an MCP server where the project (or your home folder, when it is its repository) has Antigravity settings that could bring another of that name. In Auto, one that runs in Gentle Shell works as in YOLO, and so does one in Claude with a list of tools that has some of an MCP server; in Antigravity, one with a list of tools works as in YOLO, and asks as in Normal, also in YOLO, unless the list has both `edit` and `write`. Only one agent that writes works in a folder at a time, those of your other tabs included.

You see them beside Gentle Shell's own subagents, with **Stop**, in the tab, the Command center and the phone. To choose them, open a role in Profiles: their models are listed as any other provider's. **All agents** sets them for every one; with Antigravity's, the reviews keep their model, and it says so. With Claude's, a review of Gentle Shell runs in your own Claude, with no tools, settings, hooks or MCP servers and without saving a session. Not in WSL, a container or a virtual machine. If they can't start, the tab works as before and the tool says why.

---

### Agents (⌘⇧A) — Every helper, live

Gentle Agents helpers: status, last step and the thread (Activity tab). With Gentle Shell 4.8+ the list comes from its Desktop channel (`list_subagents` and live `agents_update`), with each helper's model, tokens and cost (an in-flight helper's cost reads "unavailable" until known), and **Stop** cancels it host-side (`cancel_subagent`); the thread, prompt and live progress still come from Shell's `gentle-agents` activity widget, joined by task id. In the Command center, a session's context lists its subagents; choose one to see what it does, and **Open Agents** there opens this window on it.

The activity rail's **Agents** tool docks the same list in the right sidebar, beside Files and Engram: a live header (`N active · N done` and what is known of what they spent) and one row per helper of the shown tab's agent (status, agent and label, `model · effort`, tokens, cost while known, time). Click a row to read that helper's activity right there; the arrow goes back to the list.

<details>
<summary><kbd>More</kbd> <strong>Desktop channel, jobs and background subagents</strong></summary>

<br>

With an older Shell the list falls back to that widget alone (time, turns, tools) and "Ask to stop", which asks el Gentleman to run `subagent_cancel`. The Jobs tab lists every background job, newest first, with a cancel button on running ones when Shell offers `cancel_job`. Configuration → Background subagents (Off / On) runs Gentle Shell's own `/gentle:background-subagents enable|disable` in the active agent tab: with it on, helpers start in the background and their answers arrive when they finish. The row shows which source decides (project file, global file, `GENTLE_PI_BACKGROUND_SUBAGENTS`, default), in the shell's order.

</details>

---

### Profiles — Model and effort per agent

`/gentle:profiles` rebuilt as a library: every profile on the left, the chosen one on the right. One search finds profiles by name, model or effort, and chips filter by model maker. The profiles in use (this session, the default, this repo) come first; with 10 or more, the rest are grouped by the first word their names share. A profile is edited by job (Orchestrator, Explore, Build, Verify, Review, Judges, Other agents), a job opens to set one agent, and **All agents** sets one model, effort or Fast for everything at once. The efforts offered are the ones the model takes, as the agent reports them; for a model it doesn't know, every one, or only the one already saved when the model is of Claude Code or Antigravity. Over several models they are the ones that all of them take (a model with no efforts doesn't count), and none when they share none. Changing the model keeps the effort, or the nearest the new one takes: the next one up, else down. Supports Use in this session, Make default, Publish and Clear binding. With Gentle Shell 4.8+ every edit is a `set_config` through its Desktop channel, guarded by the store's revision (a concurrent change is re-read, never overwritten), and Make default / Use in this session run Shell's own `apply_profile`, showing its confirmation exactly; an older Shell keeps the direct file writes.

<details>
<summary><kbd>More</kbd> <strong>Editing, pickers and import/export</strong></summary>

<br>

Edits are a draft until Save, with a count of them and Discard. Leaving a profile with unsaved edits asks first; if the screen goes without asking (another screen takes its place), they come back with that profile while the app runs. ⋯ holds the rest: Use in this repo, Publish, Clear binding, Duplicate, Rename, Export and Delete. In the list, ↑/↓, Home and End move, Enter shows a profile, and →/← open and fold a group.

The composer's profile chip switches faster: it names the profile this session uses ("inherited" when the session didn't choose it) and opens a list with the ones in use first and every group open. Type to search as in the library, ↑/↓ to move, Enter or a click to use one in this session, Esc to go back to the composer. It is the library's own Use in this session: a refusal shows in the list, and when it needs more (Gentle Shell's confirmation, a missing sign-in, that profile's unsaved edits) the library opens there. **Edit profile** and **All profiles** open the library too. There is no chip without profiles, or when Gentle Shell can't tell which one the session uses (before 5.0.0, until you use one).

A route's model picker searches by name, id or provider (every word must match: `bridge opus`), groups models by provider, and takes ↑/↓, Enter and Esc; a custom model id is the last row. Both the route and composer pickers follow the terminal selector's order: the session's current model first, then the default if available, then the rest by provider name (an approximation of the terminal's locale-aware comparison), preserving catalog order within each provider. A list or a default that arrives while Profiles is open shows there too. The default comes from the tab's Gentle Shell (5.0.0+) via `list_agent_definitions` and reflects the agent home's settings, not a project `.pi/settings.json` override. Older backends, or backends that don't return a usable default, skip that entry in the ordering. The effort menu opens in the same style. Import (in the header) and Export this profile (in ⋯) read and write one profile in Gentle Shell's export format (`gentle-pi.agent_model_profile`): export suggests `profiles.export.json` in the config home, the file `/gentle:profiles import` reads in a terminal; importing a name that exists asks before replacing it.

A profile Gentle Shell binds to a Claude account in `claude-profile-accounts.json` shows "Claude: <account>" next to its name, and a person icon in the list ("not configured" when the file has no such account), and Configuration › Claude bridge lists the accounts with the profiles bound to each. Only the account names are read, never the tokens; Usage and the plan-limits chip still show one Claude plan, since Gentle Shell doesn't say which account a window belongs to.

</details>

---

### Permissions — Normal, Auto, YOLO or Super YOLO

Normal / Auto / YOLO / Super YOLO picker. With Gentle Shell 4.8+ the live mode and the default come from Shell (`get_permission_mode`), and the choice applies to the live session through `set_permission_mode` (and is saved as the default, also from a Claude or Antigravity tab), with no restart; an older Shell gets the previous behavior: the app reads and saves `permission-mode.json` and starts a new session.

A mode keeps its name when you change models, but **Normal** doesn't ask for the same in each agent. The picker says so too:

| The tab runs on | In Normal it asks before |
| --- | --- |
| **Anthropic · subscription**, **Gemini · subscription** | Editing files and most commands. Claude runs a few that only read, such as `cat`, without asking, and Antigravity writes without asking in a project inside the system's temporary folder. |
| Any Gentle Shell model | Guarded commands (`git push`, `git rebase`, forced branch deletion, `npm publish` and others that can lose data) and edits outside the project or the system's temporary folder. Other commands, and edits in the project, run without asking. |

In **YOLO**, Claude and Antigravity edit files without asking and still ask before most commands. In **Super YOLO** their permission requests are answered without asking you, and their questions still reach you. What they ask permission for and reads, shows, sends or changes a private path (`.env`, `.ssh`, keys, `auth.json`, `secrets/`, cloud credentials; a command that only has a program load one, as `docker compose --env-file .env up`, runs) or is a catastrophic command (recursive removal of `/` or your home, `git reset --hard`, forced clean or push) is denied; where the app can't tell, it asks. It reads the command, not what a script it runs does. **In Claude, what it runs without asking is not checked against those lists**: in Super YOLO that is most commands and reads, so a forced push can go through. gentle-ai's own rules for Claude still deny it, in every mode, the plain forms of the worst: reading `.env` files, keys and credentials, and removing the whole disk or your home. What Antigravity runs without asking isn't checked either. From your phone, a session's bar shows its mode and lets you choose another for that session.

<details>
<summary><kbd>More</kbd> <strong>Live modes and older Shells</strong></summary>

<br>

With a Gentle Shell newer than 4.8.0, a mode changed in the terminal (`/gentle:mode`, `/gentle:yolo`) moves the chip too, and an edit to the profiles made outside the app (an editor, `/gentle:profiles`) reaches an open Profiles screen.

</details>

---

### Review mode — Receipt-driven development, one click away

Beside the permission chip, with a Gentle Shell newer than 4.8.0: "Review on / off" for receipt-driven development, what decides it (the default, this repository, or machine-wide), and Turn on / Turn off for this repository or for all of them. Gentle Shell's own confirmation is shown as sent and nothing changes until you approve it. Hidden on 4.8.0 or without `gentle-ai`.

To keep reviews enabled without a prompt on each run, use `/gentle:review-session-permission` with a compatible Shell. Choose **Always allow (this session and repository)** before the first review or in the review prompt. The picker and session action follow the interface language, even while open. This applies to the current session and Git clone, including its worktrees. Choose **Ask every time** to restore prompts. Super YOLO does not change this setting.

![RDD session permission choices in Spanish](images/rdd-session-permission.png)

---

### Where agents run — WSL2, a Linux VM or a container

Configuration → General → **Where agents run** keeps the app as the native frontend and runs your agents, terminals, git and Setup elsewhere: on **WSL** (Windows: pick a distro; the ones with `gentle-shell` are marked, and the default one that has it is suggested) or through a **Command** that reaches another environment (OrbStack `orb -m dev --`, Lima `limactl shell dev`, a container `docker exec -i dev`). A project opened from `\\wsl.localhost\<distro>\` always runs in that distro. In WSL, agents use the proxy and certificate variables your shell there exports (`HTTPS_PROXY`, `NODE_EXTRA_CA_CERTS`…), as when you start them from a WSL terminal. Setup checks Node.js, Gentle Shell and your providers there and opens a terminal there to fix what's missing; signing in to a provider is `/login` in that terminal. Engram, Maestro, Gentle Tower and the music player install and run there too. In WSL, Configuration, sessions and usage read the distro's own Gentle Shell home. Open agent tabs stay where they started.

---

### Providers (🔑) — Sign in once, from the app

Sign in with a subscription (Claude Pro/Max, ChatGPT, Copilot, …) or an API key (DeepSeek, OpenAI, Gemini, …), or sign out. It runs Pi's own `ModelRuntime.login` through a small Node helper, and Pi writes `auth.json` as `/login` does.

Under its name, each row also says where the provider's requests go: the host they are sent to, and its region where one family serves from more than one (Z.AI's China and international endpoints), so a key is stored under the right one.

Your own Claude Code and Antigravity are two more rows, **Anthropic · subscription** and **Gemini · subscription**, on this computer or on the machine the tab's session runs on:

- **Sign in** opens the maker's own page in your browser. If no browser opens, **Copy address** gives you the page to open yourself. If the page gives you a code, paste it in the app. If it doesn't, the app goes on by itself when you finish there. When you are signed in already, the button says **Sign in again**: use it to change the account.
- **Install** shows when the program isn't there. It runs the maker's own install command, shows how it goes, and then offers **Sign in**, unless you were already signed in.
- Neither needs Node.js or Gentle Shell. Signing out is done in the program itself.
- They aren't offered when your agents run in WSL, a container or through a command of yours.

<details>
<summary><kbd>More</kbd> <strong>How sign-in works</strong></summary>

<br>

A running backend only reads credentials when it starts, so signing in or out restarts the open agent tabs and resumes their conversations (a tab mid-turn waits for the turn to end); the model picker then lists that provider's models.

</details>

---

### Usage & stats — Subscription windows and local cost

Subscription windows and local token/cost stats, in place of `/gentle:usage` and `/gentle:stats`. With Gentle Shell 4.8+ the windows come from Shell itself (`get/refresh_subscription_usage` and `rate_limit` events), Claude's 5h/7d included; an older Shell keeps the app's own ChatGPT/Codex and NaN requests. The providers the agent tab's session spends from (its model's, and the ones its profile routes agents to) come first, marked "in use". In the composer, right after the effort picker, a plan-limits chip shows the current model provider's windows in a popover — the plan in the header with a text "See all →" opening this screen, one row per window ordered shortest first (5-hour reads "5-hour limit", a week "Weekly · all models"), with the local reset clock ("resets at 5:30 p.m." today, "resets Sun 6:00 a.m." later), the percent and a thin bar — asked for once the session has a model and hidden while the session reports no limits (on an older Shell the legacy limit chips keep the numbers, and the popover would say "Plan limits need a Gentle Shell newer than 4.8.0" instead). When the profile routes agents to several providers, the chip shows the most pressing one with `+N` and its popover lists every provider with its most-used window, most pressing first.

<details>
<summary><kbd>More</kbd> <strong>Where the numbers come from</strong></summary>

<br>

With a Shell newer than 4.8 (its `main`), Local stats come from Shell's own `/gentle:stats` aggregation (`get_usage_stats`: totals, models, projects, daily tokens); 4.8 and older keep the app's scan of the session files.

</details>

<p align="right"><a href="#top">Back to top ↑</a></p>

<p align="center">
  <img src="assets/brand/terminal-divider.svg" width="480" alt="">
</p>

<a id="build-test-and-preview"></a>

## Build, test and preview

### Gentle Design — The design canvas, in a floating card

Use **Zoom browser** in a page’s header, or press your configured leader then `z` with the header focused. **Restore** or the same shortcut returns a docked page to its slot, a floating page to its frame, or a browser pane to its split, without reloading the page.

When Gentle Shell's design canvas opens (`/gentle:design`, or the model's `gentle_design` tool), it waits in the title bar's instance tray (see Instances); open it from there and it shows in a floating browser card, bottom-right by default: drag its header to move it, any edge or corner to resize it, double-click the header or use the button to maximize it. A maximized card shows **Restore** in its header; that button, Esc or another double-click puts it back where it was. Esc works with the keyboard on the card or in its page, but the page gets it first: an Esc the site uses (to close its own menu or dialog) stays there. The header's − hides the card in the instance tray, and its ✕ (last in the header) closes it, page and all, like ✕ in the tray. With the keyboard on a card, ⌘K also offers **Maximize**, **Restore**, **Hide** and **Close browser card**.

<details>
<summary><kbd>More</kbd> <strong>The card and its web view</strong></summary>

<br>

The page stays live while you resize, and the card lifts while you drag it. The canvas reloads itself as artboards change, so the card follows the design live; comments and Implement on the canvas go back to the conversation as usual. Reload, open in your browser and hide are in its header; it closes when the canvas stops. The page is the system's web view: WKWebView on macOS, WebView2 on Windows (in a popup that follows the window, since GPUI draws above child windows; rounded on Windows 11), WebKitGTK on Linux under X11. Wayland has no child windows, so on a Wayland session the app's window runs on XWayland (GNOME, KDE and most compositors provide it) and the page embeds as on X11. Terminals and agents keep the Wayland session; a browser the app has to start runs on XWayland too. Where the compositor scales X11 apps itself (GNOME by default), fractional scaling (125%, 150%) can look soft: GNOME's `xwayland-native-scaling` experimental feature and KDE's "Legacy applications: Apply scaling themselves" avoid it. Input methods (IBus, Fcitx) reach the window through XIM. To keep the window on Wayland, start the app with `GENTLE_SHELL_GPUI_WAYLAND=1`: pages then can't show inside the app, as on a Wayland session without XWayland, so the canvas stays in your browser and every page you open (a link, `/web`, **New page**, one waiting in the tray) opens there too. A page an agent opens with `gentle-browser` goes there as well, and the agent is told it can't drive it; Gentle Tower's tab offers to open its page in your browser. The app opens the canvas itself, in its card or, when pages open in your browser (Configuration › Devices › Browser), in the browser you chose (again each time the agent opens it after you closed its tab), so agent tabs ask Gentle Shell not to open a browser tab of its own; Gentle Shell 5.0.0 and older still open one, since they have no such setting. The choice applies to agent tabs started after it. The embedded page hides while a screen (palette, settings, …), a dialog or a menu is open. A notification stays readable and clickable over it: on macOS it floats over the live page; on Linux the page keeps showing and is cut out around the notification; on Windows a page hides only while a notification is over it. Pages clear of notifications are not affected.

</details>

---

### Web apps — Dev servers in the in-app browser

The in-app browser is not only for Gentle Design. `gentle-open <url>` is a shim installed at startup on the PATH the agents receive, so the model can open any http(s) page from its shell tool; the app forwards it to the running window through the single-instance server and keeps it in the instance tray.

<details>
<summary><kbd>More</kbd> <strong><code>gentle-open</code>, loopback URLs and cards</strong></summary>

<br>

A loopback dev-server URL printed by a shell tool (`http://localhost:5173`, `127.0.0.1`, `[::1]`) goes to the tray too. `/web <url>` from the composer shows the card at once. **Each different URL gets its own card**; the same URL reuses it. Web and device cards tile side by side (the hybrid web + mobile case), and the design canvas keeps its own card too. Public URLs need the explicit tool.

To reorder pages in the browser dock, drag the grip at the left of a card’s header onto another card’s header. The page moves to that spot without reloading. The Pages tray stays in creation order.

</details>

**Agents drive pages too**, like Tern's browser: `gentle-browser` (and the `browser` tool every Gentle Shell agent tab gets; native Claude and Antigravity tabs drive pages with the `gentle-browser` command from their shell) opens a named page in a card, reads it as an outline with refs, clicks, fills, types, presses keys, waits for text, runs JavaScript and takes screenshots that show in the conversation. The card says when an agent is driving it; **Take over** hands it back. Its profile button picks where the page keeps cookies and sign-ins: Shared (yours), the repository, Agent (the default for pages agents open), Private, or a profile you name; **Clear website data…** signs a profile out.

**And desktop apps**: `gentle-screen` (and the `screen` tool) launches an app an agent built, lists its windows, takes screenshots that show in the conversation, and clicks, types, presses keys and scrolls in it, so the agent checks its own work. A click, typing, a key or a scroll can bring back the window's screenshot in the same step, so the agent sees the result without a second call. It can also send several steps at once, with waits between them, that stop at the first one that fails. On macOS it can read a window as a numbered list of its buttons, fields and texts (launching an app already answers its window's) and use them by number, so a model that can't see pictures can drive an app too; what's in a password field is never read. Input only reaches apps `gentle-screen launch` started (and their child processes), never one you're using. On macOS it works with the app in the background whenever it can, so your pointer stays where you left it and the app you're using stays in front: it presses buttons and focuses text fields through Accessibility, types and sends keys straight to the app, and moves scroll bars. What can't be done that way (⌘ shortcuts, right or double clicks, clicks on a canvas or code editor, views without a scroll bar) brings the app to the front and moves the pointer, as on Windows and Linux; every answer says which (`"mode": "background"` or `"foreground"`), and `--foreground` (the tool's `foreground` option) always takes the front path. macOS asks once to let Gentle Shell record the screen and control the computer (Accessibility); Linux needs X11 (or XWayland).

---

### Devices — Simulators and emulators inside the app

iOS simulators and Android emulators inside the app, live and touchable, as tabs in a device panel docked at the right (or floating; a button switches). Configuration → Devices: **Use devices** installs Expo's device hub (the one T3 Code uses) into the app's folder; the panel's + lists every simulator and emulator and boots the one you pick headless, with its screen streamed live and touch, keyboard and hardware buttons.

<details>
<summary><kbd>More</kbd> <strong>Device hub, agents and the panel</strong></summary>

<br>

**Agents can use devices** gives new agent sessions `gentle-device` (open a device in the panel) and `agent-device` (launch apps, tap, type, take screenshots), and tells them to use only those, so a device never opens in a separate Simulator or emulator window. A device an agent starts with its own `simctl boot` or `emulator -avd` still opens in the panel. Every agent is also told to open web pages with `gentle-open`, in the app's browser. The ⏻ in the panel header shuts down the device you're looking at; closing its tab leaves it running (agents may still use it). Devices the app booted are shut down when it quits. Needs Node 22.12+; iOS needs Apple silicon and Xcode; Android needs the SDK and, for emulator video, ffmpeg (the section offers the install command).

</details>

---

### UI testing (Maestro) — Maestro, installed and connected for you

Settings → UI testing · Maestro shows what is installed (CLI, Java, whether the agent has the tools) and does everything from there: Install (or Connect to the agent when Maestro is already there), Test connection (starts the server the way the agent would: `maestro: connected, 10 tools`), Disconnect, Remove (disconnects and deletes the Maestro and Java the app installed; your own installs stay), with a live log.

<details>
<summary><kbd>More</kbd> <strong>Install, connect and remove</strong></summary>

<br>

Connecting or disconnecting reloads open tabs once their turn ends, so the agent picks the change up. The app puts a Java runtime (Temurin 21 JRE from Adoptium, only when there is no Java 17+) and the Maestro CLI (GitHub release, ~350 MB) in its own toolchain folder, both checksum-verified and without `sudo`, on macOS, Linux and Windows. Then it runs `gentle-shell mcp add maestro`, so the agent gets Maestro's tools (`mcp__maestro__*`) in new sessions (or after `/reload`): `list_devices`, `take_screenshot`, `inspect_screen` and `run` (Maestro commands and flows: launch apps, tap, type, swipe, assert), on Android emulators, iOS simulators and web pages (a Chromium Maestro manages; web support is beta in Maestro). The `maestro` command is also on the agent's shell PATH.

</details>

---

### Architecture docs (⌘K) — Docs as code, kept current

One screen for documentation as code in the workspace's `docs/`: ADRs, C4 diagrams, data model, states, flows, runbooks and more, written and kept current by the agent through the [`architecture-docs` skill](https://github.com/ismaelosuna7824/gentle-architecture-docs).

<details>
<summary><kbd>More</kbd> <strong>The architecture-docs skill</strong></summary>

<br>

It installs what is missing (the skill into Gentle Shell, the diagram renderer into the app), starts agent tabs that document the project, a feature, a decision (ADR) or what the code changed, and lists every document as current, stale, unverified or with issues (the skill's `docs-check`), each opening on click.

</details>

<p align="right"><a href="#top">Back to top ↑</a></p>

<p align="center">
  <img src="assets/brand/terminal-divider.svg" width="480" alt="">
</p>

<a id="make-it-yours"></a>

## Make it yours

### Configuration — Your Gentle Shell setup, in one place

Your existing Gentle Shell setup: home, models, profiles, sign-ins, permission mode, persona, MCP, packages (install and remove), the Claude bridge's plan when `pi-claude-bridge` is already installed (the app doesn't offer it otherwise), and the theme picker: Gentle Shell's themes, your Pi themes (`<agent dir>/themes/`), popular terminal schemes, the solid **Studio** and **Studio Light** (a sober, high-contrast pair whose panes stay opaque at any transparency, for a professional, glass-free look), the warm solid **Clay** and **Clay Light** (a calm, cream-and-graphite pair with a terracotta accent, also opaque at any transparency) and **OLED Black** (true black that stays solid at any transparency, so an OLED screen keeps those pixels off; soft pearl text and the Gentle rose), applied app-wide and to terminals, remembered across launches.

<details>
<summary><kbd>More</kbd> <strong>Themes, transparency, interface size and more</strong></summary>

<br>

Three sliders, 0–100% each, set the glass. **Transparency** (default 60%; 15% on Linux, where the desktop usually isn't blurred behind the window) sets how much of the blurred desktop, or the theme's own background, shows through the window, panes included, as in Tern. **Opacity** (default 0%) makes the areas that hold text (panes, sidebars, the composer, code, diffs, terminals) more solid on top of that: raise it if text is hard to read over a bright or busy desktop; at 100% every theme meets WCAG AA contrast (4.5:1 for text, 3:1 for hints, status colors and field borders) whatever is behind the window, and a too-dim theme color is brightened (or darkened) just enough to read on its glass. **Blur** (default 0%) softens the theme's background picture (blurred once, in the background; animated scenes are faded instead, and themes without a picture have nothing to blur). Menus, the palette and screens such as Profiles stay solid at any setting, and a theme can ask for fully solid surfaces itself (`"solid": true`, as Studio does) so Transparency and Opacity have no visible effect on it. **Interface size** (80–150%, default 100%, in 10% steps; ⌘= or ⌘+ bigger, ⌘- smaller, ⌘0 back to 100%, Ctrl on Windows and Linux, also in the app menu) scales text, spacing, the window chrome, screens and terminals in every window, remembered across launches (`interfaceScale` in the app's `settings.json`; a hand-set `1.25` matches a desktop scaled to 125% that the app doesn't see, as under WSLg). **Fonts** (Configuration › Appearance): pick the interface font, the code font (monospace text in the interface: paths, cards, the editor, diffs) and the terminal font from a searchable list of the fonts installed on your machine, with the monospace ones first for code and terminal. Code and terminal also get a size each (in px at 100 %, next to the picker); the interface text follows Interface size. With nothing chosen each keeps today's default, and the terminal follows the code font's family (not its size) unless you give it its own. The Reading Desk above the rows previews a family while you hover it or move to it with the arrow keys, without changing the app; a click or Enter applies it at once, a size applies on Enter or when you leave the field (Esc puts the old one back), and a toast lets you undo the change. Choices are remembered (`interfaceFont`, `codeFont`, `terminalFont`, `codeFontSize` and `terminalFontSize` in `settings.json`). For terminal icons, install a Nerd Font yourself (the app doesn't download one) and choose it as the terminal font. **Setup & requirements** is the first-run checklist, always here: the same checks, installs, terminal commands and sign-in. When a newer Gentle Shell is published, a card offers Update now (runs `gentle-shell upgrade`), Release notes and Skip this version. While it runs, the button shows a spinner and the elapsed time (`Updating… 1:42`, also on Update Pi), with a note that it can take several minutes and that open tabs restart when it ends. When the upgrade ends the card says how it went, from what the app actually runs afterwards: installed (open agent tabs restart on it and resume their conversations; a tab mid-turn switches when the turn ends), installed but an older launcher still comes first (with the command to remove it), or failed (with Gentle Shell's output). With a Gentle Shell newer than 4.8 (its `main`), the active agent tab's Shell answers whether there is one (`get_update_status`; the header's reload looks it up again), and also shows a newer Pi or `main` commit with the command to run, and marks packages with a newer version (**update**) with an **Update packages** button (`gentle-shell update --extensions`). Otherwise the check mirrors the launcher's own startup check: npm `gentle-pi/latest`, stable versions only, with the cache and the skipped version shared with the terminal in `~/.gentle-shell/config.json`; a "newer" answer holds for a day, a "nothing newer" is asked again after an hour, so a release shows the same day. When a newer **Engram** is out (its GitHub releases), a second card offers Update now (`brew upgrade` for Homebrew's Engram, else the release binary), Release notes and Skip this version. Agent tabs run Gentle Shell's self-contained install when there is one (`~/.gentle-shell/bin/gentle-shell`; `%LOCALAPPDATA%\gentle-shell\bin\gentle-shell.cmd` on Windows), which `gentle-shell upgrade` sets up since 4.7, ahead of an older global `gentle-pi` on your PATH; otherwise whichever `gentle-shell` is on your PATH, so updating outside the app works too.

**Gentle Shell updated outside the app** (`gentle-shell upgrade` in a terminal, gentle-ai's installer): new agent tabs start on it, and when the window comes to the front, and every minute while it is there, a notice names the version now installed and offers **Restart tabs** for the open tabs still on the previous one; they resume their conversations, and a tab mid-turn switches when the turn ends. Each installed version is offered once. Agents running in WSL, a VM or a container are asked again at most every 10 minutes.

**Typing kisses** (Configuration › Appearance): Auto, the default, lets the composer blow small pixel kisses and hearts from the caret as you type, none while the system asks to reduce motion; Off stops them for this app only (`composerParticles` in `settings.json`).

**Panel borders** (Configuration › Appearance): Neutral, the default, outlines panes, sidebars and docks with a thin light line over dark themes (dark over light ones), as in Tern. Theme uses the theme's border color instead, Custom a color you pick beside it, and Off separates them with space only (`panelBorders` and `panelBorderColor` in `settings.json`). A split's focused pane keeps its petal edge either way.

**Miniatures on every Appearance page.** As on Workspace, a visual choice is drawn so you compare it in place: in **Themes** each library theme is a small agent pane in that theme's own colors (its sky, for an animated theme) over its terminal colors, and each background **Fit** shows a picture covering, contained, centered or tiled; in **Visual effects** each **Panel borders** choice shows two panels with the edge it draws; in **Tool placement** each destination is a miniature window with its place lit and the tools placed there (still a drop target). In **Typography** the open font list draws every family in itself beside a short specimen, and each picker starts with a glyph in the family it uses. A click, or Enter after the arrows, applies a tile exactly as the plain control did; a narrower Configuration shows two per row, then today's controls with a note to widen it. Sliders, switches, Interface size, the Reading Desk, Decorations, Scene motion, Typing kisses, the background's Source and Position, each tool's placement buttons and Terminal (read only) keep their controls.

**About** (Configuration › About): the app's version and license, links to this repository and its issues, everyone who has committed to it, from [CREDITS.md](../CREDITS.md) (generated from the git history and built into the app, so no network call), and where the third-party licenses are.

</details>

---

### Animated theme backgrounds — Live scenes behind the glass

Like Claude Desktop's custom themes, or Wallpaper Engine: an app theme can put an animated scene behind the glass panes, over a sky gradient, an image (animated GIFs play) or a looping video. A scene is JavaScript run in a sandbox (embedded QuickJS: no files, network or timers; each frame is time-boxed and memory is capped), drawing pixels (shapes, text, glows, gradients) or ASCII cells and sprites. A theme can bring any picture to life (`"effects": "auto"`), and be made of **layers** drawn on the GPU: auroras, nebulas, clouds, water that mirrors the scene, rain on glass, mountain ridges, particles and your own WGSL shaders, with blend modes, depth that follows the pointer, bloom and film grain. You can also put your own picture or video behind any theme.

<details>
<summary><kbd>More</kbd> <strong>Scenes, sandbox and sharing</strong></summary>

<br>

Four themes are made of GPU layers: Boreal (northern lights over a lake), Deep Field (a nebula), Rainy Window (city lights through wet glass) and Hanami (a light theme: clouds, ridges and falling petals). A shared theme's shaders are checked and bounded before they run, so none can hang the GPU, and layers are drawn smaller on a GPU that can't keep up.

22 themes ship with scenes (Aurora, Petals, Rosefall and Rosefall Pink (falling rose petals), Heavy Rain Forest (a downpour in a misty rainforest), Tube Amp (a valve amplifier glowing in the dark), Context Rain (characters pile up as the shown conversation's context fills, and pour out when it is compacted; it reads `g.app`, see the GUIDE), EGDEV Pulso (an isometric city of tokens under a red cube), Panda (a panda waving from a bamboo grove) and Gentle Panda (the same panda in a Gentle hoodie with the rose, waving on a spring night in Japan, cherry trees in bloom, a torii, stone lanterns and Mount Fuji, in Gentle's colors), Gentle Panda Yozakura (that panda over a photo of Hirosaki Castle's moat at night, its water flowing and its cherry trees swaying; photo by 掬茶, CC BY-SA 4.0, see `crates/core/themes/examples/IMAGES.md`), and Moonlit, Koi Pond, Sakura Dusk, Neon Rain, Jellyfish, Lantern Night, Fireflies, Snow Cabin, Star Voyage, Honu Lagoon and Cloud Drift adapted from [claude-desktop-themes](https://github.com/0toshigami/claude-desktop-themes), MIT), whose live wallpapers also run unchanged. Ask any agent for one ("a theme with koi in a pond, in my colors"): every agent is pointed at `<data dir>/gentle-shell-gpui/themes/GUIDE.md` and writes the theme and its scene there; a failing scene leaves `scene-error.txt` with the error and line. Theme folders are watched, so new or edited themes appear within seconds. **Share** saves a theme as one `.gentletheme` file (scene and image inside); import one with **Import…**, a link, or by dropping it on Configuration › Appearance › Theme. Cost: a scene's script runs on its own thread and is held under 8% of one core (heavier scenes show fewer frames, down to one every 4 s); scenes move only while the window is in front and hold still with reduced motion. **Scene motion**: Smooth (default, up to 20 fps), Fluid (up to 60 fps), Calm (up to 12 fps), Still (no cost). Smooth and Fluid move a scene whose shapes stay the same from frame to frame between its frames, so its script computes at most 8 (Smooth) or 15 (Fluid) frames a second. At Smooth the app takes about 6–10% of one core on a 3440 × 1440 window with any built-in scene; Fluid uses more.

**Decorations** (Configuration › Appearance › Theme, for a theme with a backdrop): Hide drops the theme's sky, picture, scene and picture effects and keeps its colors; the scene stops, so it costs nothing. Show brings the same backdrop back. The choice applies to every theme and is kept across restarts (`themeDecorations` in `settings.json`).

**Your own background** (Configuration › Appearance › Themes › Background): Image or Video picks a file (PNG, JPEG, GIF, WebP; MP4, MOV, M4V, and WebM where the system decodes it), or drop one on the Themes page; Theme goes back to the theme's own. It shows behind any theme, with **Animate the picture** (its waterfalls, leaves, sky and lamps are found in the image itself and move, under a slow camera; nothing to draw or mark), **Fit** (Cover, Contain, Center, Tile), a **Position** anchor, **Dim**, **Parallax** (the background drifts a little against the pointer for depth; 0 is off) and **Keep the theme's scene on top** (rain over your video, say). A video plays silently in a loop at the chosen **Speed**, follows the same rules as scenes (it rests behind other apps, after two minutes without input, with reduced motion or while saving power) and, with **Pause on battery**, holds its frame on battery. Videos are decoded by the system: AVFoundation on macOS, Media Foundation on Windows, GStreamer on Linux (with the codec's plugin installed, e.g. `gstreamer1.0-libav` for H.264). Saved as `customBackground` in `settings.json`. Themes can carry a video too (`video`, `fit`, `position`, `parallax`; see the GUIDE).

</details>

---

### Music (♪) — Endless music, composed live

Gentle Shell's `/gentle:music` player, gentle-stream, in the title bar: endless music composed live (lo-fi by default, plus ambient, jazz, synthwave, chiptune, rock and more). The app follows and controls it over its own socket, and starts it and sends moods through `gentle-stream ctl … --json` (gentle-stream#29); a player installed before that (Gentle Shell's own `/gentle:music` pin, as of 4.8.0) is shown in Configuration → Music as too old, and Install puts the current one in the app's own folder (uv, Python 3.13 and the player, about 150 MB; sampled instruments are an optional 120 MB). When the app brings a newer gentle-stream than the one it installed, Update there replaces it and stops the music.

<details>
<summary><kbd>More</kbd> <strong>The player and its install</strong></summary>

<br>

The ♪ button opens a small player: the piece and its key and tempo, a live rose spectrum, play/pause, next piece, volume, and a mood field ("rainy night in a small café", any language) that recomposes the music at the next bar. A mood is one call to Gentle Shell's default model (its tokens and cost show after). The music keeps playing with the player closed; quitting the app stops music the app started. macOS and Linux.

With a gentle-stream that keeps pieces, the player also has:

- **Save** (beside the controls) keeps the piece you hear; a check shows once it is kept. **Export…** asks where and writes it as a WAV file.
- **Groove** changes the rhythm and keeps the rest, for the genres that have some. The one you chose reads "next bar" until the player gets to it.
- **Library** lists your playlists and saved pieces. Play one from its row (this starts the player when none runs); its ⋯ menu renames it, adds it to a playlist or a new one, exports it or deletes it. Unfold a playlist to take pieces out of it. Deleting asks first.

An older gentle-stream shows none of this. When agents run in a backend such as WSL, the app can't tell which piece plays, so there you export from the library and Save doesn't show whether the piece is already kept.

</details>

---

### Water reminder — Time for some water

From the moment the app opens, every so often (20 min to 2 hours, 1 hour by default) pixel water drops rain over the window, splash where they land and fill a glass on a card that says it's time for some water; then it all fades by itself.

<details>
<summary><kbd>More</kbd> <strong>Timing and settings</strong></summary>

<br>

On by default; Configuration → Water reminder turns it off, changes how often (it keeps counting from when the app opened) and has Show it now. Saved in the app's `settings.json` (`hydration`). With reduced motion only the card shows.

</details>

<p align="right"><a href="#top">Back to top ↑</a></p>

<p align="center">
  <img src="assets/brand/terminal-divider.svg" width="480" alt="">
</p>

<a id="known-gaps"></a>

## Known gaps

Known gaps and things not tested yet, so you know what to expect:

- **Signing:** macOS builds are ad-hoc signed, not notarized, and Windows builds are unsigned, hence the first-launch warnings above.
- **Claude usage on older Shells:** before Gentle Shell 4.8, Usage & stats shows nothing for Claude through `pi-claude-bridge` (Shell kept those 5h/7d windows in its terminal UI); the app sees only the bridge's high-usage warnings (the composer's `7d 57%` chip).
- **Desktop channel, untested paths:** the screens were clicked through against a real Gentle Shell 4.8.0 (permissions live, jobs and helpers with cancel, profiles save / apply / Make default with Shell's confirmation, usage, design canvas, music via `ctl --json`), but not the fallback against a Shell older than 4.8 (covered only by unit tests), nor Claude's live 5h/7d windows (they arrive from response headers of a signed-in Claude session).
- **Commit message generation** has no timeout or cancel; if `gentle-shell` hangs, the spinner stays.
- **Symlinked folders:** a workspace opened through a symlink shows no change markers in the file tree (git reports the real path).
- **Submodules** in the Branches tab are shown but have no actions.
- **Hidden tabs** restored at launch are not built at all until they are first shown (no terminal, file read, canvas or agent view exists for them), and an agent's backend starts only then. Until shown they appear in the tab strip and sidebar with a title from what was saved (the file name, or the kind and folder); a tab whose file has since been deleted disappears the first time it is shown.
- **Tabs whose folder is gone** (a removed worktree, an unplugged drive) keep that folder. An agent tab says "Folder not found" with the path and starts nothing: its conversation resumes there once the folder is back (**Try again**), and never elsewhere; **New conversation in workspace** starts an empty one in the workspace folder, and **Close tab** closes it. A terminal, Git or Tower pane opens in the workspace folder instead, with a notice naming the missing one, and is still saved with its own.
- **Markdown preview:** `#anchor` links do nothing, and a link to another `.md` file replaces the pane with no way back (open the previous one from the file tree).
- **Visual checks:** several screens were only checked from code, not on screen: the chips' cards, the App section of Configuration, the update pill, the Background subagents switch, and the Changes / Branches tabs with real repositories.

<p align="right"><a href="#top">Back to top ↑</a></p>
