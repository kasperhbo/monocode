# Bitbucket Cloud support

Spec, 26 December 2026. Tickets 1 to 7 are implemented. On 27 December they were
tried against a real repository, see "What was checked".

## Goal

People whose repositories are on Bitbucket Cloud can review pull requests, and
see the one for their current branch, without leaving MonoCode. That is what
upstream issue [#756](https://github.com/hardbeat920/monocode/issues/756) asks
for.

## Approach

Build on upstream pull request
[#828](https://github.com/hardbeat920/monocode/pull/828) by nwoolls instead of
writing a connector. It is open, merges into `main` without conflicts, and adds
a Bitbucket source to the Inbox of both apps. The maintainer asked for one
change on 30 October. The author made it, and the maintainer has not replied
since.

| #756 asks for | With #828 | Still to do |
| --- | --- | --- |
| Detect a Bitbucket remote | Yes, for the Inbox | |
| Pull request for the current branch | No | Ticket 4 |
| Title, description, state, branches | Yes | |
| Reviewers and approval status | No, because of a bug | Ticket 2 |
| Build status | Yes, including pipeline steps | |
| Stored sign-in | Yes, an API token that is checked before it is saved | |
| Data Center and a provider abstraction ("ideally") | No | Not planned |

#828 also brings diffs, posting comments, and an automation trigger for new pull
requests.

## Decisions

1. **Merge #828 whole.** The native app needs only 12 of its 44 files, but one
   clean merge keeps the author's commits and leaves no split to maintain. New
   features after that go into the native app only, in line with
   [CONTRIBUTING.md](../../CONTRIBUTING.md). A bug in connector code that exists
   in both apps is fixed in both.
2. **Sign in as #828 does,** with an Atlassian account email and an API token.
   The token needs `read:user:bitbucket`, `read:repository:bitbucket`,
   `read:pullrequest:bitbucket` and `write:pullrequest:bitbucket`. Build steps
   also need `read:pipeline:bitbucket`. No OAuth.
3. **No provider abstraction.** The Inbox picks a provider with a `match`, and
   Bitbucket is one more arm.
4. **The branch's pull request comes from the remote MonoCode pushes to.** A
   checkout with GitHub as `origin` and Bitbucket as a second remote keeps
   showing the GitHub pull request.

## Tickets

The work is tracked in [issue 8](https://github.com/kasperhbo/monocode/issues/8).
Each ticket below has its own steps and checks. Tickets 1 to 5 complete #756,
and 6 and 7 go beyond it. All of them need ticket 1 except ticket 3, and ticket
4 also needs ticket 3.

| Ticket | Result |
| --- | --- |
| [1. Connector from PR #828](https://github.com/kasperhbo/monocode/issues/1) | Bitbucket pull requests in the Inbox, with diffs, comments and builds |
| [2. Reviewers and approvals](https://github.com/kasperhbo/monocode/issues/2) | Reviewers, "Review requested" and "1 of 2 approved" are shown |
| [3. Links polled as GitHub](https://github.com/kasperhbo/monocode/issues/3) | A linked Bitbucket pull request no longer triggers GitHub requests |
| [4. Current branch](https://github.com/kasperhbo/monocode/issues/4) | The Changes panel and the phone show the branch's pull request |
| [5. Request limit](https://github.com/kasperhbo/monocode/issues/5) | An open Inbox with 10 repositories stays under Bitbucket's 1,000 requests an hour |
| [6. Create](https://github.com/kasperhbo/monocode/issues/6) | "Create PR" works for Bitbucket branches |
| [7. Merge, decline, draft](https://github.com/kasperhbo/monocode/issues/7) | The Inbox has the same actions as for GitHub, except reopening |

## Not planned

- Bitbucket Data Center, OAuth and webhooks.
- Bitbucket issues. Atlassian removed them, and the API answers 410.
- Approving, requesting changes and replying to comments.
- New-activity notices for a linked Bitbucket pull request, and link previews in
  the transcript. New pull requests still notify through the Inbox.
- The branch's pull request in projects opened over SSH.
- A separate automation trigger for drafts. With #828, a draft triggers "Pull
  request opened".
- New features in the Tauri app beyond #828.

## Risks

- **This repository may stop moving.** Since 23 December the
  [README](../../README.md) says that feature work has moved to MonoCode v2,
  which is not in this repository. Upstream may never merge #828 or this work.
  Tickets 1 to 3 give a usable result for the least effort; the others can wait
  until it is clear what v2 supports.
- **Tokens expire** after at most one year. MonoCode then reports an invalid
  token until the user connects again.
- **Some merges were never seen live.** A merge that waits in a merge queue, and
  one that is blocked by required approvals or builds, are tested with a local
  stand-in server only.

## What was checked

On 26 December 2026, with read-only requests to `api.bitbucket.org`:

- List rows have no `reviewers` or `participants`, and have both when requested
  (three public repositories).
- The branch query finds the right pull request, excludes other repositories,
  accepts an escaped quote and answers 400 to an unescaped one.
- Builds by pull request and by head commit are the same (12 pull requests).
- Steps by build number and by UUID are the same (12 builds). Both forms of
  pipeline link that #828 recognizes are in use.
- Merge strategies and merge checks are returned as described in ticket 7.

On 27 December 2026, with the native app's own code and a private test
repository:

- Creating a pull request, a comment, "Convert to draft", "Ready for review" and
  declining work, and the title and description survive a draft change.
- All six merge strategies work and keep the source branch. Bitbucket accepts a
  merge with an empty answer and finishes it later, and MonoCode waited for that.
- A merge conflict and a draft are named as the reason that a merge is blocked.
- A second pull request for the same branch, one without changes, one for a
  missing branch and a second decline are refused with Bitbucket's own reason.
- The steps of a running and a finished pipeline are shown.
- A pull request's branch opens in a new worktree.

The request limit comes from
[Atlassian's documentation](https://support.atlassian.com/bitbucket-cloud/docs/api-request-limits/).
Statements about how MonoCode and #828 behave come from reading the code (#828 at
`1c9a5fc5`) and its check results. Neither was run before 27 December.
