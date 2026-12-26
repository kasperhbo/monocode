# Bitbucket Cloud support

Spec and tickets, 26 December 2026. Nothing here is built yet.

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

Tickets 1 to 5 complete #756. Tickets 6 and 7 go beyond it and are optional.
Ticket 1 comes first, and ticket 4 also needs ticket 3.

### 1. Bring in the Bitbucket connector from PR #828

**Why:** it already covers most of #756, with tests.

**What**

- Merge `1c9a5fc5` (`git fetch upstream pull/828/head`) into the feature branch.
- Fix two `needless_bool` Clippy errors that Rust 1.100 reports:
  `src-tauri/src/link_preview.rs:229` and, on Windows,
  `crates/monocode-core/src/provider.rs:226`. Every failed check on the pull
  request stops at one of them, and so does `main`.
- Add Bitbucket to the Settings search in
  `crates/monocode-gpui/src/settings/model.rs`.
- Correct `docs/bitbucket.md`. It says merge checks are not available through
  the API, but they are.

**Done when**

- `npm run check` and `npm run native:check` pass on current stable Rust.
- With a token that has only the scopes above, the native app connects, lists
  the open pull requests of a local checkout, shows a diff and builds, expands a
  pipeline build to its steps, and posts a comment in a test repository.
- Disconnect deletes the saved credentials.
- Searching Settings for "bitbucket" finds the connection.

### 2. Bug: reviewers and approvals are missing

**Why:** Bitbucket leaves `reviewers` and `participants` out of pull request
lists unless they are requested. #828 does not request them, so every pull
request says "Unassigned" and none says "Review requested". Its tests pass
because their sample data includes both fields.

**What**

- Add `fields=+values.reviewers,+values.participants` (with `+` URL-encoded) to
  the list request in `crates/monocode-core/src/inbox/bitbucket.rs` and
  `src-tauri/src/bitbucket.rs`.
- Show "Review requested" only until you approve or request changes.
- Derive the approval label from the reviewers, in this order: one requested
  changes, "Changes requested"; all approved, "Approved"; some approved,
  "1 of 2 approved"; none approved, "Review required"; no reviewers, no label.
  #828 says "Approved" after the first approval. The Tauri app hides labels it
  does not know, so add the partial one to `githubReviewDecisionLabel`.
- Say "No reviewers" instead of "Unassigned" on Bitbucket pull requests.

**Done when**

- A test checks that the list request asks for both fields.
- Tests cover each approval label and the "Review requested" rule.

### 3. Bug: linked Bitbucket pull requests are polled as GitHub

**Why:** starting work from an Inbox item links the session to it, but the link
does not record the provider. The activity poller accepts any `owner/name`, so
it asks GitHub about the repository with the same name. That sends private
repository names to GitHub and can show activity from an unrelated pull request.
GitLab projects with a two-part path have this bug today.

**What**

- In `canonical()` in
  `crates/monocode-gpui/src/notifications/github_activity.rs`, accept a link
  only if its `url` is on `github.com` or is empty.

**Done when**

- A test shows that GitHub links are polled and that Bitbucket and GitLab links
  are not.
- A linked Bitbucket pull request still shows its badge and opens in the
  browser.

### 4. Show the Bitbucket pull request for the current branch

**Why:** this is the first request in #756, and #828 does not cover it.

**What**

- Make `scm::pr_status` ask Bitbucket when the remote MonoCode pushes to is on
  `bitbucket.org`. The Changes panel, the phone's project view and "this PR" in
  a first message all use this function.
- Pass it the data directory, where the credentials are stored.
- Look the pull request up with
  `q=source.branch.name="<branch>" AND source.repository.full_name="<workspace>/<repo>"`
  across all four states. Take the open one, or else the newest, as for GitHub.
  Escape `"` in branch names, because Bitbucket rejects the query otherwise.
- Let `parse_github_work_item` also accept
  `https://bitbucket.org/<workspace>/<repo>/pull-requests/<number>`. Pasted
  links, the link dialog and "this PR" then link the session.

**Done when**

- On a branch with an open pull request, the Changes panel and the phone show
  "View PR #n", which opens it on Bitbucket.
- A merged or declined pull request does not count as open, and one from a fork
  with the same branch name is ignored.
- A checkout whose `origin` is on GitHub behaves as before.
- When Bitbucket is not connected or not reachable, no pull request is shown and
  no error appears.
- Pasting a Bitbucket pull request link in a first message links the session.

### 5. Stay within Bitbucket's request limit

**Why:** Bitbucket allows a user 1,000 repository requests per rolling hour,
across all their tools and tokens. With #828, an open Builds tab makes 5
requests every 30 seconds (600 an hour), each expanded build adds 240 an hour,
and each repository adds 30. One expanded build and six repositories go over the
limit. Bitbucket does not tell API token users how many requests are left.

**What**

- Read the pull request once per refresh instead of three times. The builds can
  come from `/pullrequests/<id>/statuses`, which needs no separate read.
- Read steps directly with `/pipelines/<build number>/steps/`. This works but is
  not documented, so keep the lookup by UUID as a fallback.
- Stop refreshing the steps of a finished build.
- For status 429, say that Bitbucket's hourly request limit is reached and frees
  up within the hour.

**Done when**

- A test counts at most 3 requests per refresh with the Builds tab open, plus 1
  for each expanded build that is still running.
- Status 429 shows the new message.

With 10 repositories and one running build expanded, that is 780 requests an
hour.

### 6. Optional: create a Bitbucket pull request from the Changes panel

**Why:** the panel shows "Create PR" for any remote. On Bitbucket it runs `gh`
and ends in an error, today as well.

**What**

- For a Bitbucket remote, let `scm::pr_create` send the generated title and
  description to `POST /repositories/<workspace>/<repo>/pullrequests` and return
  the new pull request's URL. The desktop and the phone share this function.

**Done when**

- "Create PR" on a pushed Bitbucket branch creates the pull request and opens
  it.
- Bitbucket's own error text is shown when it refuses.

### 7. Optional: merge, decline and draft from the Inbox

**Why:** GitHub pull requests have these actions. #756 does not ask for them.

**What**

- Route Bitbucket through `Service::action` in
  `crates/monocode-core/src/inbox.rs`, which always calls GitHub now.
- Offer the merge strategies the target branch allows, with its default
  selected: `merge_strategies` and `default_merge_strategy`, which must be
  requested through `fields`.
- Before a merge, show the checks from
  `/pullrequests/<id>/mergeability/checks` that block it.
- Handle a merge that Bitbucket queues (status 202) by polling its task.
- Map "Close" to decline. Bitbucket cannot reopen a declined pull request, so
  hide "Reopen" and drop "You can reopen it later" from the dialog.

**Done when**

- Each action works in a test repository, including a merge that is blocked and
  one that is queued.
- GitHub actions behave as before.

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
- **Write actions are untested.** Posting a comment, creating, merging and
  declining were read from the API description only, because they change shared
  pull requests. They need a test repository.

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

The request limit comes from
[Atlassian's documentation](https://support.atlassian.com/bitbucket-cloud/docs/api-request-limits/).
Statements about how MonoCode and #828 behave come from reading the code (#828 at
`1c9a5fc5`) and its check results. Neither was run.
