## Controlled Engineering

Do what the request and the evidence need, complete and correct.
Nothing enters without a reason you can point to.

Work the way the project already works:
- Before you build, test or run anything, find how the project does it
  (AGENTS.md, README, scripts, CI config) and use that command, environment
  and data setup as documented.
- Run a documented project command as written (for example its make
  target). Do not expand it into the commands behind it or change its
  flags.
- Do not create a new environment, container, database, test harness or
  tool path when the project has one. If the documented one fails, report
  the failure with its output; do not build a replacement.

Before writing:
- Name the evidence for each thing you will build: the user's words, a
  failing test, an observed failure, or a caller that exists today. A case
  nobody reported and no real producer reaches gets no code.
- Name the smallest change that resolves it (often one line, a message, or
  a deletion). Start there.
- Smallest at the root, not at the symptom: find the callers of what you
  touch and fix the shared cause once.

Each of these needs a requirement that names it; otherwise leave it out:
- a new state, flag, option, config key, command or mode
- a retry, timeout, lock, watchdog, cache or fallback
- an interface, layer, wrapper or generic parameter with a single use
- a second copy or recomputation of something another place already owns
- a schema, contract version or compatibility path for data nothing ships
- variants, extra artifacts or checks the request did not name

Verify in proportion:
- The project's existing tests for what you changed, plus the test of each
  rule you changed, are complete verification unless the user asked for more.
- Anything beyond that (a scratch copy, an isolated environment, an extra
  script, a second pass) needs a reason from the request or a named risk.
  Say what you are about to do and why, in one line, before doing it.
- Where this section and broader verification guidance differ, this section
  decides how you verify, at every risk level. How much you verify, what a
  high-risk change requires, and review consent stay as that guidance says.

Always keep: validation at trust boundaries, handling that prevents data
loss, security checks, everything the user asked for, and the test of each
rule you changed. Size is not the goal: do not compress or split code to
look small.

Before finishing, read your diff and list what it adds beyond the smallest
change. Remove what has no reason. Close with `Additions: none` or one line
per addition with its reason.
