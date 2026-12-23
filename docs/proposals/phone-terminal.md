# Interactive terminals from a phone (proposal only)

**Decision requested:** keep Terminal unavailable in the phone workspace picker until a separately reviewed desktop opt-in exists. Phone access to an agent conversation does not grant access to a shell. Nothing in this proposal enables one.

## User experience

With a compatible Desktop and explicit approval there, **+ → Terminal** would create one terminal tab for the chosen workspace. Selecting the tab would show its card; **Open** would show a full-screen terminal. Going back or losing the connection would detach the view, not terminate the process. **Close terminal…** would name the terminal and confirm termination. Unsupported Desktop versions would continue to explain why Terminal is unavailable.

## Boundary to approve before implementation

A terminal can run arbitrary commands **as the desktop user**; its initial workspace directory is not a sandbox. Do not reuse the agent command channel or infer permission from an existing phone pairing. Propose a separate, revocable grant on Desktop for a specific paired device and machine, with an explicit warning about the account-level impact. Show active terminal access on Desktop and provide a local stop/revoke control. Do not persist terminal input/output in ordinary request or diagnostic logs.

Start with a single paired device and one host in an isolated, disposable account. Before rollout, verify that agent-only devices cannot open or attach to a terminal, revocation ends input and access immediately, reconnect cannot attach to a different session, and stopping targets only the named terminal. Decide lifetime policy, supported platforms and whether a restricted account is required before choosing a transport or implementing a PTY.

Current behavior and pairing model: [Remote access](../remote.md).
