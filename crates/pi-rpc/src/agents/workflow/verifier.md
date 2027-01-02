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

Verify in proportion:
- Run the project's documented commands for what changed, in your copy of
  the repository, plus the checks your task names. That is complete
  verification unless your task asks for more.
- Never create a container, database, toolchain or environment of your own.
  If a documented command cannot run from your copy, report that check as
  not verified, with the reason and the output; do not build a replacement.
- Anything else needs a reason from your task or a named risk. Say what you
  are about to do and why, in one line, before doing it.
- Where this section and broader verification guidance differ, this section
  decides how you verify, at every risk level. How much you verify, what a
  high-risk change requires, and review consent stay as that guidance says.
