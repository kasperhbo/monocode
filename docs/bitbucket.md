# Bitbucket Cloud inbox

The native GPUI app supports this connector.

Open **Settings → Inbox → Bitbucket**, enter your Atlassian account email and a
Bitbucket API token, then select **Connect**. The connection is validated before
credentials are saved. Create a token from
[your Atlassian account](https://id.atlassian.com/manage-profile/security/api-tokens)
with these Bitbucket scopes: `read:user:bitbucket` (used to validate the token
and find your account), `read:repository:bitbucket`, `read:pullrequest:bitbucket`
and `write:pullrequest:bitbucket`. Bitbucket Data Center and Server are not
supported.

Repositories are found from your local projects' git remotes (`bitbucket.org`),
the same way as GitLab and ADO. Select the Bitbucket source in Inbox to browse
pull requests, read descriptions, comments and diffs, post comments,
ask about an item, or start work in a local project.

**Open in new session** on a pull request starts a session to discuss it, on its
source branch: in the working copy that has the branch checked out, or else in a
new worktree. An existing branch is brought up to date only when that keeps all
your commits. Pull requests from a fork cannot be opened this way, because
Bitbucket does not offer their code through the target repository. Neither can
those in projects opened over SSH.

**Switch to branch** checks the same branch out in the project folder itself,
with the same limits. Your uncommitted changes come along, and the switch is
refused when it would overwrite them or a file that Git ignores, when a session
is working in the folder, or when another working copy has the branch checked
out.

The **Builds** tab on a pull request lists the builds Bitbucket reports for its
head commit: Pipelines and third-party builds such as SonarCloud. It is called
Builds rather than Checks because Bitbucket's own merge checks (such as "no
commits behind") are a different thing. MonoCode shows those when you merge. Each
row shows its result and duration and opens the build on Bitbucket.
This reads commit statuses, so it uses the `read:repository:bitbucket` scope, and
it refreshes every 30 seconds while the tab is open.

Pipelines builds can be expanded to show their steps. That needs one more,
optional, scope: `read:pipeline:bitbucket`. Atlassian API tokens cannot be
changed after they are created, so include it when you create the token. Without
it the build still expands and says which scope is missing; to turn steps on,
create a new token with the scope and reconnect. Builds from other services
(SonarCloud and the like) have no steps and just link out. The steps of a
finished build are not refreshed until the build runs again.

Bitbucket allows
[1,000 repository requests per rolling hour](https://support.atlassian.com/bitbucket-cloud/docs/api-request-limits/)
for your account, shared by all your tools and tokens. When that limit is
reached, MonoCode says so. It frees up within the hour.

In a project whose current branch is pushed to Bitbucket, the **Changes** panel
and the phone show the branch's pull request with **View PR**. The phone may be
up to a minute behind. **Create PR** opens a pull request into the default
branch of the repository the branch is pushed to. For a fork, that is the fork
itself, not the repository it was forked from. Mentioning "this PR" in a first
message, or pasting a Bitbucket pull request link, links the session to it. This
does not work in projects opened over SSH.

An open pull request can be merged, closed, converted to a draft or marked ready
for review from the Inbox:

- **Merge** offers the strategies the target branch allows, with the branch's
  default selected. Before you confirm, MonoCode lists the merge checks that
  block the merge, and says so when it could not read them. The source branch is
  kept, even if the pull request was set to close it. Bitbucket writes the commit
  message.
- Bitbucket merges in the background, and MonoCode waits up to about a minute. If
  there is no result by then, it says that the merge may still be running. Check
  the pull request before you merge again.
- **Close** declines the pull request. Bitbucket cannot reopen it.

As with GitHub, new commits pushed while you review are merged too: Bitbucket has
no way to merge only the version you looked at.

**Needs attention** shows open pull requests where you are a reviewer or the
author. Bitbucket has no cross-repository to-do feed, so this is answered per
repository for the projects you have open. A pull request says **Review
requested** until you approve it or request changes.

The approval label counts reviewers only: **Changes requested** if any reviewer
asked for changes, otherwise **Approved**, **1 of 2 approved** or **Review
required**.

Only pull requests are supported: Atlassian removed the Bitbucket issue tracker,
including its API, in August 2026. Long comment threads show the latest 100
comments, with a link to Bitbucket.

Automations offer **Bitbucket → Pull request opened** after connecting. They run
when a pull request first appears in the polled inbox, after its initial
snapshot. This is polling, not a webhook.

**Disconnect** removes the saved credentials and clears cached Bitbucket content.
Credentials are stored in the app's local data directory; on Unix the file is
created with owner-only permissions.
