#!/usr/bin/env python3
"""The solvers list: who can merge a pull request with `/solve`.

`.github/solvers.txt` holds one GitHub login per line. The Solvers workflow
runs this script from main's copy, never a pull request's:

- `solve`: someone wrote `/solve` on a PR. It merges the PR when the commenter
  is on the list and every check below passes; otherwise it says why.
- `edit`: adds or removes a login through a pull request it opens and merges
  once its required checks pass (`main` takes no direct commit). Only the
  owners of `/.github/` in CODEOWNERS can.
- `guard`: closes open PRs that change the list; it's edited only by `edit`,
  whose PRs (a `solvers-edit/` branch of this repository, opened by an owner
  of `/.github/`) it leaves alone.
- `ci`: someone on the list wrote `/ci`, `/retest`, `/ci-status` or
  `/ci-cancel` on a PR; it acts on the CI runs of the PR's current commit.

`solve` merges only when:

- the commenter isn't the PR's author, and the PR isn't a Draft;
- the commenter's latest review approves the PR's current commit, so the merge
  is the code they read (`--match-head-commit` pins it);
- every check finished green, and GitHub says it merges cleanly;
- it touches none of the sensitive paths in `pr_risk_report.py` (CI, build
  scripts, dependencies, packaging, the updater...): those need a Code Owner.

`ci` works on the newest `pull_request` run of each workflow for the PR's
current commit:

- `/ci` re-runs every finished run, and approves a run waiting for a
  maintainer (a first-time contributor's fork) unless the commenter wrote the
  PR or it touches a sensitive path: approving runs its code on CI, so those
  wait for a maintainer who read it;
- `/retest` re-runs only the failed and cancelled jobs;
- `/ci-status` answers with every check's state;
- `/ci-cancel` cancels the runs still queued or in progress.

`ci` needs only the Actions token with `actions: write`, never the owner's.

Merges and edits to the list use the repository owner's token ($OWNER_TOKEN,
the `SOLVE_TOKEN` secret), as if the owner had done them: the Actions token
can't get past the approvals `main` asks for, and a merge with it wouldn't
start CI on `main`. Comments, reads and closing PRs use the Actions token
($GH_TOKEN), so they show up as the bot.

Input comes from environment variables (see each command), never from argv
built with `${{ }}`, so a comment can't inject anything.

Usage: solvers.py solve|edit|guard|ci|--self-test
"""

from __future__ import annotations

import base64
import json
import os
import subprocess
import sys
import time
import urllib.parse

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from pr_risk_report import SENSITIVE_PATHS

LIST = ".github/solvers.txt"
OWNED = "/.github/"
EDIT_BRANCH = "solvers-edit/"
VERDICTS = {"APPROVED", "CHANGES_REQUESTED", "DISMISSED"}
GREEN = {"SUCCESS", "NEUTRAL", "SKIPPED"}
FIELDS = "number,author,isDraft,headRefOid,baseRefName,baseRefOid,mergeable,reviews,statusCheckRollup,changedFiles"
# GitHub's compare lists at most this many files.
COMPARE_LIMIT = 300
CI_COMMANDS = ("/ci", "/retest", "/ci-status", "/ci-cancel")
RUNNING = {"requested", "queued", "pending", "waiting", "in_progress"}
RETRYABLE = {"failure", "cancelled", "timed_out", "startup_failure"}
# action → (endpoint under actions/runs/{id}/, what the comment says when it
# worked, and when GitHub refused it).
RUN_ACTIONS = {
    "approve": ("approve", "approved", "approve"),
    "rerun": ("rerun", "re-running", "re-run"),
    "rerun-failed": ("rerun-failed-jobs", "re-running the failed jobs of", "re-run the failed jobs of"),
    "cancel": ("cancel", "cancelling", "cancel"),
}
NOTHING = {
    "/ci": "no CI run for this commit yet (a push that changes only docs doesn't start one)",
    "/retest": "nothing failed: no job to retry",
    "/ci-cancel": "nothing is running",
}


def gh(*args: str, as_owner: bool = False) -> str:
    """Runs `gh` against $GH_REPO and returns stdout; `as_owner` uses $OWNER_TOKEN instead of $GH_TOKEN."""
    env = None
    if as_owner:
        if not os.environ.get("OWNER_TOKEN"):
            raise SystemExit("::error::The SOLVE_TOKEN secret isn't set (docs/security.md#repository-settings-admins).")
        env = {**os.environ, "GH_TOKEN": os.environ["OWNER_TOKEN"]}
    return subprocess.run(["gh", *args], check=True, capture_output=True, text=True, env=env).stdout


def logins(text: str) -> list[str]:
    """The logins in a solvers list: no comments, blanks or leading `@`."""
    return [line.strip().lstrip("@") for line in text.splitlines() if line.strip() and not line.lstrip().startswith("#")]


def render(text: str, names: list[str]) -> str:
    """`text`'s leading comment block followed by `names`, sorted."""
    header = []
    for line in text.splitlines():
        if not line.lstrip().startswith("#"):
            break
        header.append(line)
    return "\n".join([*header, *sorted(names, key=str.lower)]) + "\n"


def owners(codeowners: str, pattern: str = OWNED) -> list[str]:
    """User logins owning `pattern` in a CODEOWNERS file (the last matching line wins; teams don't count)."""
    found: list[str] = []
    for line in codeowners.splitlines():
        parts = line.split("#", 1)[0].split()
        if parts and parts[0] == pattern:
            found = [p[1:] for p in parts[1:] if p.startswith("@") and "/" not in p]
    return found


def has(names: list[str], login: str) -> bool:
    return login.lower() in (n.lower() for n in names)


def edit_pr(pr: dict, allowed: list[str]) -> bool:
    """Whether `pr` is one `edit` opened: a `solvers-edit/` branch of this repository, by an owner of `/.github/`."""
    return pr["headRefName"].startswith(EDIT_BRANCH) and not pr["isCrossRepository"] and has(allowed, pr["author"]["login"])


def on_list(login: str) -> bool:
    """Whether `login` is on the checked-out default branch's solvers list."""
    with open(LIST, encoding="utf-8") as f:
        return has(logins(f.read()), login)


def changed_paths(pr: dict) -> list[str] | None:
    """Every path `pr`'s head commit touches, a renamed file's old path included (moving
    a file out of a sensitive path touches it); None when there may be more than GitHub
    lists. Compared by commit, not read from the PR, so a push in between can't swap the
    files checked for another commit's."""
    found = gh(
        "api", f"repos/{{owner}}/{{repo}}/compare/{pr['baseRefOid']}...{pr['headRefOid']}",
        "--jq", ".files[] | [.filename, .previous_filename // empty] | @json",
    )  # fmt: skip
    files = [json.loads(line) for line in found.splitlines() if line]
    if len(files) >= COMPARE_LIMIT:
        return None
    return [path for file in files for path in file]


def sensitive_files(paths: list[str] | None) -> list[str] | None:
    """The sensitive ones among `paths`; None when `paths` is None (an incomplete listing)."""
    if paths is None:
        return None
    return sorted({path for path in paths if any(rx.search(path) for rx, _ in SENSITIVE_PATHS)})


def check_state(check: dict) -> str:
    """A status-check rollup entry as `pending`, `failing` or `passing`."""
    if check["__typename"] == "CheckRun":
        if check["status"] != "COMPLETED":
            return "pending"
        return "passing" if check["conclusion"] in GREEN else "failing"
    if check.get("state") in ("PENDING", "EXPECTED"):
        return "pending"
    return "passing" if check.get("state") == "SUCCESS" else "failing"


def blockers(pr: dict, paths: list[str] | None, solver: str, default_branch: str) -> list[str]:
    """Why `solver`'s `/solve` can't merge `pr`, which touches `paths` (see `changed_paths`); empty when it can."""
    reasons: list[str] = []
    head = pr["headRefOid"]
    if pr["author"]["login"].lower() == solver.lower():
        return ["you can't solve your own PR: someone else on the solvers list reviews it"]
    if pr["isDraft"]:
        reasons.append("it's still a Draft")
    if pr["baseRefName"] != default_branch:
        reasons.append(f"it targets `{pr['baseRefName']}`, not `{default_branch}`")

    verdict = None
    for review in pr["reviews"]:
        login = (review.get("author") or {}).get("login") or ""
        if login.lower() == solver.lower() and review["state"] in VERDICTS:
            verdict = review
    if verdict is None or verdict["state"] != "APPROVED":
        reasons.append("approve it first (Files changed → Review changes → Approve), then write `/solve`")
    elif (verdict.get("commit") or {}).get("oid") != head:
        reasons.append(f"your approval is for an older commit; review the changes up to {head[:7]} and approve again")

    checks = pr["statusCheckRollup"]
    if not checks:
        reasons.append("no checks ran (a first-time contributor's run may need a maintainer's approval)")
    pending, failing = [], []
    for check in checks:
        name = check.get("name") or check.get("context") or "?"
        state = check_state(check)
        if state == "pending":
            pending.append(name)
        elif state == "failing":
            failing.append(name)
    if pending:
        reasons.append("checks still running: " + ", ".join(pending) + "; write `/solve` again when they're green")
    if failing:
        reasons.append("checks failing: " + ", ".join(failing))

    if pr["mergeable"] == "CONFLICTING":
        reasons.append(f"it conflicts with `{default_branch}`")
    elif pr["mergeable"] != "MERGEABLE":
        reasons.append("GitHub hasn't worked out whether it merges cleanly yet; write `/solve` again in a minute")

    sensitive = sensitive_files(paths)
    if sensitive is None:
        reasons.append(f"it changes {pr['changedFiles']} files, too many to check here; it needs a Code Owner")
    elif sensitive:
        reasons.append("it touches sensitive paths, so a Code Owner merges it: " + ", ".join(f"`{p}`" for p in sensitive))
    return reasons


def solve() -> int:
    """Env: PR, SOLVER, BODY, DEFAULT_BRANCH. Reads the list from the checked-out default branch."""
    pr_number, solver = os.environ["PR"], os.environ["SOLVER"]
    command = (os.environ["BODY"].splitlines() or [""])[0].split()
    if not command or command[0] != "/solve":
        return 0

    def say(text: str) -> None:
        gh("pr", "comment", pr_number, "--body", text)

    if not on_list(solver):
        say(f"@{solver}, only people on the solvers list (`{LIST}`) can merge with `/solve`. Your review still counts: someone on the list takes it from there.")
        return 0

    pr = json.loads(gh("pr", "view", pr_number, "--json", FIELDS))
    for _ in range(5):  # GitHub computes mergeability lazily.
        if pr["mergeable"] != "UNKNOWN":
            break
        time.sleep(3)
        pr = json.loads(gh("pr", "view", pr_number, "--json", FIELDS))

    paths = changed_paths(pr)
    reasons = blockers(pr, paths, solver, os.environ["DEFAULT_BRANCH"])
    if reasons:
        say(f"@{solver}, not merging yet:\n\n" + "\n".join(f"- {r}" for r in reasons))
        return 0

    head = pr["headRefOid"]
    if not os.environ.get("OWNER_TOKEN"):
        say(f"@{solver}, everything checks out, but `/solve` isn't set up to merge yet (no `SOLVE_TOKEN`); a maintainer will merge it.")
        return 1
    try:
        # `--admin` gets past the approval `main` asks for, like the owner's own
        # Merge button; this script already checked CI and the approval.
        gh("pr", "merge", pr_number, "--merge", "--admin", "--match-head-commit", head, as_owner=True)
    except subprocess.CalledProcessError as err:
        say(f"@{solver}, GitHub refused the merge: {err.stderr.strip()}")
        return 1
    say(f"Merged {head[:7]}, approved by @{solver} with `/solve`.")
    return 0


def latest_runs(runs: list[dict], repo: str, branch: str) -> list[dict]:
    """The newest run of each workflow (a re-run keeps its id) pushed from `repo`'s
    `branch`, the PR's head, by name. Another PR on the same commit has another head;
    a run's `pull_requests` can't tell them apart, it's empty for a fork's."""
    latest: dict[int, dict] = {}
    for run in runs:
        if (run["head_repo"] or "").lower() != repo.lower() or run["head_branch"] != branch:
            continue
        if run["workflow_id"] not in latest or run["id"] > latest[run["workflow_id"]]["id"]:
            latest[run["workflow_id"]] = run
    return sorted(latest.values(), key=lambda run: run["name"].lower())


def awaiting_approval(run: dict) -> bool:
    return "action_required" in (run["status"], run["conclusion"])


def link(run: dict) -> str:
    return f"[{run['name']}]({run['html_url']})"


def approval_blocker(pr: dict, paths: list[str] | None, solver: str) -> str | None:
    """Why `solver` can't approve the waiting runs of `pr`, which touches `paths`; None when they can."""
    if pr["author"]["login"].lower() == solver.lower():
        return "you wrote this PR"
    sensitive = sensitive_files(paths)
    if sensitive is None:
        return f"it changes {pr['changedFiles']} files, too many to check here"
    if sensitive:
        return "it touches " + ", ".join(f"`{p}`" for p in sensitive)
    return None


def plan(command: str, runs: list[dict], blocker: str | None) -> tuple[list[tuple[str, dict]], list[str]]:
    """What `command` does to `runs` (the newest of each workflow): (action, run) pairs
    with an action from RUN_ACTIONS, and notes on the runs it leaves alone.
    `blocker` is why waiting runs can't be approved, None when they can."""
    actions: list[tuple[str, dict]] = []
    notes: list[str] = []
    for run in runs:
        waiting = awaiting_approval(run)
        running = not waiting and run["status"] in RUNNING
        if command == "/ci-cancel":
            if running:
                actions.append(("cancel", run))
        elif waiting:
            if blocker is not None:
                notes.append(f"{link(run)} waits for a maintainer to read and approve it ({blocker})")
            elif command == "/ci":
                actions.append(("approve", run))
            else:
                notes.append(f"{link(run)} hasn't run yet; `/ci` approves it")
        elif running:
            notes.append(f"{link(run)} is still running")
        elif command == "/ci":
            actions.append(("rerun", run))
        elif run["conclusion"] in RETRYABLE:
            actions.append(("rerun-failed", run))
    return actions, notes


def status_lines(checks: list[dict], runs: list[dict]) -> list[str]:
    """`/ci-status`'s answer: every check, failing first, then the runs waiting for approval."""
    order = {"failing": 0, "pending": 1, "passing": 2}
    lines = []
    for check in sorted(checks, key=lambda c: order[check_state(c)]):
        name = check.get("name") or check.get("context") or "?"
        url = check.get("detailsUrl") or check.get("targetUrl")
        lines.append(f"- **{check_state(check)}**: " + (f"[{name}]({url})" if url else name))
    lines += [f"- **waiting for approval**: {link(run)}" for run in runs if awaiting_approval(run)]
    return lines or ["- no checks have run on this commit"]


def ci() -> int:
    """Env: PR, SOLVER, BODY. Reads the list from the checked-out default branch."""
    pr_number, solver = os.environ["PR"], os.environ["SOLVER"]
    words = (os.environ["BODY"].splitlines() or [""])[0].split()
    if not words or words[0] not in CI_COMMANDS:
        return 0
    command = words[0]

    def say(text: str) -> None:
        gh("pr", "comment", pr_number, "--body", text)

    if not on_list(solver):
        say(f"@{solver}, only people on the solvers list (`{LIST}`) can use `{command}`.")
        return 0

    try:
        pr = json.loads(gh("pr", "view", pr_number, "--json", "author,headRefOid,headRefName,headRepository,headRepositoryOwner,baseRefOid,statusCheckRollup,changedFiles"))
        head = pr["headRefOid"]
        found = gh(
            "api", "--paginate", f"repos/{{owner}}/{{repo}}/actions/runs?event=pull_request&head_sha={head}&per_page=100",
            "--jq", ".workflow_runs[] | {id, name, workflow_id, status, conclusion, html_url, head_branch, head_repo: .head_repository.full_name}",
        )  # fmt: skip
        # A deleted fork has no head repository, and no run can match it.
        owner = (pr["headRepositoryOwner"] or {}).get("login")
        repo = f"{owner}/{(pr['headRepository'] or {}).get('name')}"
        runs = latest_runs([json.loads(line) for line in found.splitlines() if line], repo, pr["headRefName"])
        sharing, paths = 0, None
        if command != "/ci-status":
            # Runs name a head, not a PR: with two open PRs on one head, they're shared.
            head_filter = urllib.parse.quote(f"{owner}:{pr['headRefName']}", safe="")
            heads = gh("api", f"repos/{{owner}}/{{repo}}/pulls?state=open&per_page=100&head={head_filter}", "--jq", ".[].head.repo.full_name")
            sharing = sum(1 for line in heads.splitlines() if line.lower() == repo.lower())
            paths = changed_paths(pr)
    except subprocess.CalledProcessError as err:
        say(f"@{solver}, `{command}` couldn't read this PR's runs from GitHub: {err.stderr.strip()}. Write it again in a minute.")
        return 1
    if sharing > 1:
        say(f"@{solver}, another open PR comes from the same branch, so its CI runs are this PR's too; a maintainer handles them from the Actions tab.")
        return 0

    if command == "/ci-status":
        say(f"@{solver}, checks on {head[:7]}:\n\n" + "\n".join(status_lines(pr["statusCheckRollup"], runs)))
        return 0

    actions, notes = plan(command, runs, approval_blocker(pr, paths, solver))
    lines, failed = [], False
    for action, run in actions:
        endpoint, done, refused = RUN_ACTIONS[action]
        try:
            gh("api", "--method", "POST", f"repos/{{owner}}/{{repo}}/actions/runs/{run['id']}/{endpoint}")
            lines.append(f"{done} {link(run)}")
        except subprocess.CalledProcessError as err:
            lines.append(f"couldn't {refused} {link(run)}: {err.stderr.strip()}")
            failed = True
    lines += notes
    say(f"@{solver}, `{command}` on {head[:7]}:\n\n" + "\n".join(f"- {line}" for line in lines or [NOTHING[command]]))
    return 1 if failed else 0


def edit() -> int:
    """Env: ACTION (add|remove), LOGIN, ACTOR, DEFAULT_BRANCH."""
    action, actor, branch = os.environ["ACTION"], os.environ["ACTOR"], os.environ["DEFAULT_BRANCH"]
    login = os.environ["LOGIN"].strip().lstrip("@")

    codeowners = base64.b64decode(gh("api", f"repos/{{owner}}/{{repo}}/contents/.github/CODEOWNERS?ref={branch}", "--jq", ".content")).decode()
    allowed = owners(codeowners)
    if not has(allowed, actor):
        print(f"::error::Only the owners of {OWNED} in CODEOWNERS ({', '.join('@' + a for a in allowed) or 'nobody'}) can edit the solvers list.")
        return 1

    current = json.loads(gh("api", f"repos/{{owner}}/{{repo}}/contents/{LIST}?ref={branch}"))
    text = base64.b64decode(current["content"]).decode()
    names = logins(text)
    if action == "add":
        try:
            login = gh("api", f"users/{login}", "--jq", ".login").strip()
        except subprocess.CalledProcessError:
            print(f"::error::GitHub has no user @{login}.")
            return 1
        if has(names, login):
            print(f"@{login} is already on the list.")
            return 0
        names.append(login)
    else:
        if not has(names, login):
            print(f"@{login} isn't on the list.")
            return 0
        names = [n for n in names if n.lower() != login.lower()]

    # `main` takes no direct commit, so the change goes through a pull request,
    # merged as the owner once the checks `main` requires pass.
    title = f"chore(solvers): {action} @{login}"
    head = f"{EDIT_BRANCH}{action}-{login.lower()}-{int(time.time())}"
    base_sha = gh("api", f"repos/{{owner}}/{{repo}}/git/ref/heads/{branch}", "--jq", ".object.sha").strip()
    gh("api", "--method", "POST", "repos/{owner}/{repo}/git/refs", "-f", f"ref=refs/heads/{head}", "-f", f"sha={base_sha}", as_owner=True)
    commit = gh(
        "api", "--method", "PUT", f"repos/{{owner}}/{{repo}}/contents/{LIST}",
        "-f", f"message={title}\n\nRequested by @{actor} with the Solvers workflow.",
        "-f", "content=" + base64.b64encode(render(text, names).encode()).decode(),
        "-f", f"sha={current['sha']}",
        "-f", f"branch={head}", "--jq", ".commit.sha", as_owner=True,
    ).strip()  # fmt: skip
    url = gh(
        "pr", "create", "--base", branch, "--head", head, "--title", title,
        "--body", f"Requested by @{actor} with **Actions → Solvers → Run workflow**. The workflow merges it once the checks `{branch}` requires pass.",
        as_owner=True,
    ).strip()  # fmt: skip
    number = url.rstrip("/").rsplit("/", 1)[1]
    print(f"Opened {url}; waiting for its checks.")

    try:
        for _ in range(30):  # Checks show up a little after the PR opens.
            if json.loads(gh("pr", "view", number, "--json", "statusCheckRollup", as_owner=True))["statusCheckRollup"]:
                break
            time.sleep(10)
        gh("pr", "checks", number, "--watch", "--required", "--fail-fast", "--interval", "30", as_owner=True)
        # `--admin`, as `/solve` merges: the owner gets past the ruleset that
        # restricts updates to `main` only through it (checks already passed).
        gh("pr", "merge", number, "--merge", "--admin", "--delete-branch", "--match-head-commit", commit, as_owner=True)
    except subprocess.CalledProcessError as err:
        reason = (err.stderr or err.stdout or "").strip()[-1500:]
        gh(
            "pr", "comment", number, "--body",
            f"The Solvers workflow didn't merge this:\n\n```\n{reason}\n```\n\nIf a check failed for a reason unrelated to the list (a flaky test), re-run it and merge this PR; otherwise close it and run the workflow again.",
            as_owner=True,
        )  # fmt: skip
        print(f"::error::{url} wasn't merged: {reason}")
        return 1
    print(f"{'Added' if action == 'add' else 'Removed'} @{login} ({url}).")
    return 0


def guard() -> int:
    """Closes every open PR that changes the solvers list, except `edit`'s own."""
    with open(".github/CODEOWNERS", encoding="utf-8") as f:
        allowed = owners(f.read())
    prs = json.loads(gh("pr", "list", "--state", "open", "--limit", "500", "--json", "number,files,changedFiles,headRefName,isCrossRepository,author"))
    for pr in prs:
        if edit_pr(pr, allowed):
            continue
        paths = [f["path"] for f in pr["files"]]
        if pr["changedFiles"] > len(paths):
            files = gh("api", "--paginate", f"repos/{{owner}}/{{repo}}/pulls/{pr['number']}/files", "--jq", ".[].filename")
            paths = files.split()
        if LIST in paths:
            gh(
                "pr", "close", str(pr["number"]), "--comment",
                f"This PR changes `{LIST}`, which isn't edited in pull requests: the repository owner manages it with the Solvers workflow. Closing it; open a new PR without that file.",
            )  # fmt: skip
            print(f"Closed #{pr['number']}.")
    return 0


def self_test() -> int:
    """Checks which runs each CI command touches."""

    def run(id: int, workflow: int, status: str, conclusion: str | None = None, branch: str = "feature", repo: str = "Fork/r") -> dict:
        return {"id": id, "name": f"w{workflow}", "workflow_id": workflow, "status": status, "conclusion": conclusion, "html_url": "u", "head_branch": branch, "head_repo": repo}

    passed, failed, running = run(1, 1, "completed", "success"), run(2, 2, "completed", "failure"), run(3, 3, "in_progress")
    cancelled, waiting = run(4, 4, "completed", "cancelled"), run(5, 5, "completed", "action_required")
    runs = [passed, failed, running, cancelled, waiting]

    def acts(command: str, blocker: str | None = None) -> list[tuple[str, int]]:
        return [(action, r["id"]) for action, r in plan(command, runs, blocker)[0]]

    cases = [
        ("the newest run of each workflow", [r["id"] for r in latest_runs([run(7, 1, "completed"), run(9, 1, "queued"), run(8, 2, "completed")], "fork/r", "feature")], [9, 8]),
        ("only the PR's own head", [r["id"] for r in latest_runs([run(7, 1, "completed"), run(9, 1, "completed", branch="other"), run(8, 1, "completed", repo="else/r")], "fork/r", "feature")], [7]),
        ("/ci re-runs finished runs, approves the waiting one", acts("/ci"), [("rerun", 1), ("rerun", 2), ("rerun", 4), ("approve", 5)]),
        ("/ci never approves past a blocker", acts("/ci", "sensitive"), [("rerun", 1), ("rerun", 2), ("rerun", 4)]),
        ("/retest retries only failed and cancelled runs", acts("/retest"), [("rerun-failed", 2), ("rerun-failed", 4)]),
        ("/retest never approves", ("approve", 5) in acts("/retest"), False),
        ("/ci-cancel cancels only what runs", acts("/ci-cancel"), [("cancel", 3)]),
        ("a run still running is left alone", ("rerun", 3) in acts("/ci"), False),
        ("a blocker is said on the waiting run", any("sensitive" in n for n in plan("/ci", runs, "sensitive")[1]), True),
        ("guard spares edit's own PR", edit_pr({"headRefName": "solvers-edit/add-x-1", "isCrossRepository": False, "author": {"login": "Owner"}}, ["owner"]), True),
        ("guard closes a fork's solvers-edit/ branch", edit_pr({"headRefName": "solvers-edit/add-x-1", "isCrossRepository": True, "author": {"login": "owner"}}, ["owner"]), False),
        ("guard closes a non-owner's solvers-edit/ branch", edit_pr({"headRefName": "solvers-edit/add-x-1", "isCrossRepository": False, "author": {"login": "writer"}}, ["owner"]), False),
        ("guard closes an owner's other branch", edit_pr({"headRefName": "feature", "isCrossRepository": False, "author": {"login": "owner"}}, ["owner"]), False),
    ]  # fmt: skip
    wrong = [(name, got, want) for name, got, want in cases if got != want]
    for name, got, want in wrong:
        print(f"FAIL {name}: got {got!r}, want {want!r}")
    print(f"{len(cases) - len(wrong)}/{len(cases)} cases ok")
    return 1 if wrong else 0


def main() -> int:
    if sys.argv[1:] == ["--self-test"]:
        return self_test()
    commands = {"solve": solve, "edit": edit, "guard": guard, "ci": ci}
    if len(sys.argv) != 2 or sys.argv[1] not in commands:
        print(__doc__.strip().splitlines()[-1], file=sys.stderr)
        return 2
    return commands[sys.argv[1]]()


if __name__ == "__main__":
    sys.exit(main())
