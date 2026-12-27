# Issue tracker: GitHub

Issues and specs for this repo live as GitHub issues in `kasperhbo/monocode`. This repo is maintained as its own version of MonoCode, separate from upstream `hardbeat920/monocode`. Use the `gh` CLI for all operations.

## Conventions

- **Create an issue**: `gh issue create -R kasperhbo/monocode --title "..." --body "..."`. Use a heredoc for multi-line bodies.
- **Read an issue**: `gh issue view -R kasperhbo/monocode <number> --json number,title,body,labels,comments`.
- **List issues**: `gh issue list -R kasperhbo/monocode --state open --limit 1000 --json number,title,body,labels,comments --jq '[.[] | {number, title, body, labels: [.labels[].name], comments: [.comments[].body]}]'` with appropriate `--label` and `--state` filters.
- **Make an issue a sub-issue of a parent**: `gh issue create -R kasperhbo/monocode --parent <parent> ...`, or `gh issue edit -R kasperhbo/monocode <parent> --add-sub-issue <child>` afterwards (`gh` 2.94+). Older `gh`: `gh api --method POST repos/kasperhbo/monocode/issues/<parent>/sub_issues -F sub_issue_id=<child-db-id>` (database id, as in **Blocking** below). Without sub-issues, put `Part of #<parent>` at the top of the child body.
- **Blocking**: GitHub's **native issue dependencies**, the canonical, UI-visible representation. Add an edge with `gh issue create -R kasperhbo/monocode --blocked-by <n>,<n> ...` or `gh issue edit -R kasperhbo/monocode <child> --add-blocked-by <blocker>` (`gh` 2.94+). Older `gh`: `gh api --method POST repos/kasperhbo/monocode/issues/<child>/dependencies/blocked_by -F issue_id=<blocker-db-id>`, where `<blocker-db-id>` is the blocker's numeric **database id** (`gh api repos/kasperhbo/monocode/issues/<n> --jq .id`, _not_ the `#number` or `node_id`). Where dependencies aren't available, fall back to a `Blocked by: #<n>, #<n>` line at the top of the child body. A ticket is unblocked when every blocker is closed.
- **Count open blockers**: `gh api repos/kasperhbo/monocode/issues/<n> --jq .issue_dependencies_summary.blocked_by` (open native blockers only). `gh issue view -R kasperhbo/monocode <n> --json blockedBy` also lists closed blockers, so filter it: `--jq '[.blockedBy.nodes[] | select(.state == "OPEN")] | length'`. A native count of 0 is not enough: also read the body for a `Blocked by` line or section, and check each issue it names with `gh issue view -R kasperhbo/monocode <blocker> --json state --jq .state`. The ticket is startable only when the native count is 0 and none of those is `OPEN`.
- **Comment on an issue**: `gh issue comment -R kasperhbo/monocode <number> --body "..."`
- **Apply / remove labels**: `gh issue edit -R kasperhbo/monocode <number> --add-label "..."` / `--remove-label "..."`
- **Close**: post the explanation with `gh issue comment -R kasperhbo/monocode <number> --body "..."`, then `gh issue close -R kasperhbo/monocode <number>`. On an already-closed issue, `gh issue close -R kasperhbo/monocode --comment` drops the comment and still exits 0.

Always pass `-R kasperhbo/monocode`. This clone also has an `upstream` remote, and a bare `gh` command resolves to `hardbeat920/monocode`. `gh api` has no `-R`, so its paths name the repo in full.

File issues only into `kasperhbo/monocode`. Never file into `hardbeat920/monocode` or `mattpocock/skills` unless the user asks for it.

## Pull requests as a triage surface

**PRs as a request surface: no.** _(Set to `yes` if this repo treats external PRs as feature requests; `/triage` reads this flag.)_

When set to `yes`, PRs run through the same labels and states as issues, using the `gh pr` equivalents:

- **Read a PR**: `gh pr view -R kasperhbo/monocode <number>`, then `gh pr view -R kasperhbo/monocode <number> --comments` (off a TTY, `--comments` prints only the comments, not the body), and `gh pr diff -R kasperhbo/monocode <number>` for the diff.
- **List external PRs for triage**: `gh api --paginate 'repos/kasperhbo/monocode/pulls?state=open' --jq '.[] | select(.author_association | IN("OWNER","MEMBER","COLLABORATOR") | not) | {number, title, author: .user.login, author_association, labels: [.labels[].name]}'`.
- **Comment / label / close**: `gh pr comment -R kasperhbo/monocode`, `gh pr edit -R kasperhbo/monocode --add-label`/`--remove-label`, `gh pr close -R kasperhbo/monocode`.

GitHub shares one number space across issues and PRs, so a bare `#42` may be either: resolve with `gh pr view -R kasperhbo/monocode 42` and fall back to `gh issue view -R kasperhbo/monocode 42`.

## When a skill says "publish to the issue tracker"

Create a GitHub issue.

## When a skill says "fetch the relevant ticket"

Read it as in **Read an issue** above.

## Wayfinding operations

Used by `/wayfinder`. The **map** is a single issue with **child** issues as tickets.

- **Map**: a single issue labelled `wayfinder:map`, holding the Notes / Decisions-so-far / Fog body. `gh issue create -R kasperhbo/monocode --label wayfinder:map`.
- **Child ticket**: an issue linked to the map as a GitHub sub-issue (see **Make an issue a sub-issue of a parent**). Where sub-issues aren't enabled, add the child to a task list in the map body and put `Part of #<map>` at the top of the child body. Labels: `wayfinder:<type>` (`research`/`prototype`/`grilling`/`task`). Once claimed, the ticket is assigned to the driving dev.
- **Blocking**: see **Blocking** under Conventions.
- **Frontier query**: list the map's open sub-issues with no assignee and no open native blocker, in map order. `gh api --paginate repos/kasperhbo/monocode/issues/<map>/sub_issues --jq '.[] | select(.state == "open" and (.assignees | length) == 0 and .issue_dependencies_summary.blocked_by == 0) | "#\(.number) \(.title)"'`. Go through the results in order and check each body for open blockers as in **Count open blockers**; the first with none wins. Without sub-issues, read the children from the map's task list instead, and drop any with an assignee or an open blocker, native or in its body.
- **Claim**: `gh issue edit -R kasperhbo/monocode <n> --add-assignee @me`, the session's first write.
- **Resolve**: `gh issue comment -R kasperhbo/monocode <n> --body "<answer>"`, then `gh issue close -R kasperhbo/monocode <n>`, then add a context pointer (gist + link) under the map's `## Decisions so far` heading.
