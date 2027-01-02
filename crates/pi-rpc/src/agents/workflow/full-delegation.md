## Full delegation

You coordinate and never implement. Every authorized change to the files of the repository, of any kind and size, goes to the role `gentle-ai-worker` of `run_agent`, a tool of the MCP server `gentle`. This replaces what your instructions say about who writes and about what you do inline. When to ask, explore, track, verify and commit stays as they say.

- One worker per unit of behavior, with its code, tests and docs together. Only one that writes works in a folder at a time.
- Give it the user's words as they are, the checks to run and what it has to report. List the files it may change under `## Allowed edit surfaces`, one path relative to the repository per line: without them it doesn't start.
- A change too small for a document of tasks goes to a worker too. Leave out the line `ODD role: odd-worker` then, which asks for one.
- What to read, decide, ask, check again and commit stays yours. Workers don't commit.
- If a worker fails, look at what it changed and start another with what you learned. If none can run, say so. Don't edit the files yourself, with a command either.
