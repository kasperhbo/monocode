//! Native Bitbucket Cloud adapter; preserves the original provider contract and credential format.
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::scm::Pr;

const API_BASE: &str = "https://api.bitbucket.org/2.0";
const BITBUCKET_HOST: &str = "bitbucket.org";
const DEFAULT_LIMIT: u32 = 40;
/// Largest `pagelen` Bitbucket accepts on the pull request list; larger
/// result limits are fetched across pages.
const MAX_PR_PAGE: u32 = 50;
/// Cap on rows gathered across pages for statuses, steps and pipeline lookups.
const MAX_LISTED_ROWS: usize = 500;
/// Bounds pagination even when pages are empty and `next` loops back.
const MAX_PAGES: usize = 50;
const ALL_STATES: &str = "&state=OPEN&state=MERGED&state=DECLINED&state=SUPERSEDED";
const HTTP_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_DIFF_BYTES: usize = 2 * 1024 * 1024;
const USER_AGENT: &str = "MonoCode";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BitbucketStatus {
    pub connected: bool,
    pub email: String,
}

#[derive(Serialize, Deserialize, Clone)]
struct BitbucketConfig {
    email: String,
    token: String,
    #[serde(default)]
    account_id: String,
    /// Overrides the API origin in tests; never persisted.
    #[cfg_attr(test, serde(default))]
    #[cfg_attr(not(test), serde(skip))]
    api_base: String,
}

impl BitbucketConfig {
    fn api_base(&self) -> &str {
        if self.api_base.is_empty() {
            API_BASE
        } else {
            self.api_base.trim_end_matches('/')
        }
    }
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BitbucketLabel {
    pub name: String,
    pub color: String,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BitbucketAssignee {
    pub login: String,
    pub avatar_url: String,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BitbucketWorkItem {
    pub kind: String,
    pub number: i64,
    pub title: String,
    pub url: String,
    pub state: String,
    pub updated_at: String,
    pub labels: Vec<BitbucketLabel>,
    pub assignees: Vec<BitbucketAssignee>,
    pub draft: bool,
    pub repo: String,
    pub attention_reason: String,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BitbucketWorkItemDetails {
    pub body: String,
    pub author: String,
    pub author_avatar_url: String,
    pub base_ref_name: String,
    pub head_ref_name: String,
    pub fork: bool,
    pub review_decision: String,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BitbucketWorkItemComment {
    pub id: String,
    pub kind: String,
    pub author: String,
    pub author_avatar_url: String,
    pub body: String,
    pub created_at: String,
    pub url: String,
    pub state: String,
    pub path: String,
    pub line: Option<i64>,
    pub resolved: bool,
    pub thread_id: String,
    pub replies: Vec<BitbucketWorkItemComment>,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BitbucketWorkItemThread {
    pub comments: Vec<BitbucketWorkItemComment>,
    pub truncated: bool,
    pub review_decision: String,
    pub base_ref_name: String,
    pub head_ref_name: String,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BitbucketPrFile {
    pub path: String,
    pub additions: i64,
    pub deletions: i64,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BitbucketPrDiff {
    pub additions: i64,
    pub deletions: i64,
    pub files: Vec<BitbucketPrFile>,
    pub patch: String,
    pub truncated: bool,
}

/// Same shape as the GitHub checks payload so the Checks tab is shared.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BitbucketPrCheck {
    pub name: String,
    pub workflow: String,
    pub state: String,
    pub url: Option<String>,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BitbucketPrChecks {
    pub head_oid: String,
    pub checks: Vec<BitbucketPrCheck>,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BitbucketBuildStep {
    pub name: String,
    pub state: String,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
}

/// Same shape as the GitHub check details so the expanded row is shared.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BitbucketBuildDetails {
    pub steps: Vec<BitbucketBuildStep>,
    pub annotations: Vec<Value>,
    pub notice: Option<String>,
}

pub fn bitbucket_status(app: PathBuf) -> Result<BitbucketStatus, String> {
    let config = read_config(&app)?;
    Ok(BitbucketStatus {
        connected: config.is_some(),
        email: config.map(|config| config.email).unwrap_or_default(),
    })
}

pub fn bitbucket_set_config(
    app: PathBuf,
    email: String,
    token: String,
) -> Result<BitbucketStatus, String> {
    let email = email.trim().to_string();
    let token = token.trim().to_string();
    if token.is_empty() {
        delete_config(&app)?;
        return Ok(BitbucketStatus {
            connected: false,
            email,
        });
    }
    if email.is_empty() || email.contains(char::is_whitespace) {
        return Err("Enter your Atlassian account email".into());
    }
    let mut config = BitbucketConfig {
        email,
        token,
        account_id: String::new(),
        api_base: String::new(),
    };
    let response = bitbucket_get(&config, "/user")?;
    config.account_id = string_field(&response.value, "account_id")
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "Bitbucket did not return the current user".to_string())?;
    write_config(&app, &config)?;
    Ok(BitbucketStatus {
        connected: true,
        email: config.email,
    })
}

pub fn bitbucket_repo(app: PathBuf, cwd: String) -> Result<String, String> {
    require_config(&app)?;
    bitbucket_repo_for(&expand_home(&cwd))
}

pub fn bitbucket_list_work_items(
    app: PathBuf,
    cwd: String,
    kind: String,
    assigned_to_me: bool,
    state: String,
    limit: Option<u32>,
) -> Result<Vec<BitbucketWorkItem>, String> {
    let config = require_config(&app)?;
    let repo = bitbucket_repo_for(&expand_home(&cwd))?;
    bitbucket_list_work_items_for(
        &config,
        &repo,
        &kind,
        assigned_to_me,
        &state,
        limit.unwrap_or(DEFAULT_LIMIT),
    )
}

pub fn bitbucket_work_item_details(
    app: PathBuf,
    repo: String,
    kind: String,
    number: i64,
) -> Result<BitbucketWorkItemDetails, String> {
    let config = require_config(&app)?;
    let repo = validate_repo(&repo)?;
    bitbucket_work_item_details_for(&config, &repo, &kind, number)
}

pub fn bitbucket_work_item_thread(
    app: PathBuf,
    repo: String,
    kind: String,
    number: i64,
) -> Result<BitbucketWorkItemThread, String> {
    let config = require_config(&app)?;
    let repo = validate_repo(&repo)?;
    bitbucket_work_item_thread_for(&config, &repo, &kind, number)
}

pub fn bitbucket_work_item_comment(
    app: PathBuf,
    repo: String,
    kind: String,
    number: i64,
    body: String,
) -> Result<String, String> {
    let config = require_config(&app)?;
    let repo = validate_repo(&repo)?;
    bitbucket_work_item_comment_for(&config, &repo, &kind, number, &body)
}

pub fn bitbucket_pr_diff(
    app: PathBuf,
    repo: String,
    number: i64,
) -> Result<BitbucketPrDiff, String> {
    let config = require_config(&app)?;
    let repo = validate_repo(&repo)?;
    bitbucket_pr_diff_for(&config, &repo, number)
}

pub fn bitbucket_pr_checks(
    app: PathBuf,
    repo: String,
    number: i64,
) -> Result<BitbucketPrChecks, String> {
    let config = require_config(&app)?;
    let repo = validate_repo(&repo)?;
    bitbucket_pr_checks_for(&config, &repo, number)
}

pub fn bitbucket_build_details(
    app: PathBuf,
    repo: String,
    build: String,
) -> Result<BitbucketBuildDetails, String> {
    let config = require_config(&app)?;
    let repo = validate_repo(&repo)?;
    bitbucket_build_details_for(&config, &repo, &build)
}

/// Extract only pipeline result links belonging to this repository.
pub fn build_id(url: &str, repo: &str) -> Option<String> {
    let url = url::Url::parse(url).ok()?;
    if url.scheme() != "https" || url.host_str() != Some("bitbucket.org") || url.port().is_some() {
        return None;
    }
    let prefix = format!("/{repo}/");
    if !url
        .path()
        .to_lowercase()
        .starts_with(&prefix.to_lowercase())
    {
        return None;
    }
    let path = &url.path()[prefix.len()..];
    let number = if let Some(rest) = path.strip_prefix("pipelines/results/") {
        rest.trim_end_matches('/')
    } else if path.trim_end_matches('/') == "addon/pipelines/home" {
        url.fragment()?
            .strip_prefix("!/results/")?
            .trim_end_matches('/')
    } else {
        return None;
    };
    if number.starts_with('0') || number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(number.into())
}

fn bitbucket_list_work_items_for(
    config: &BitbucketConfig,
    repo: &str,
    kind: &str,
    assigned_to_me: bool,
    state: &str,
    limit: u32,
) -> Result<Vec<BitbucketWorkItem>, String> {
    validate_kind(kind)?;
    let all = state.trim().eq_ignore_ascii_case("all");
    let limit = limit.max(1);
    let page_size = limit.min(MAX_PR_PAGE);
    let account_id = config.account_id.as_str();
    if assigned_to_me && account_id.is_empty() {
        return Err("Reconnect Bitbucket in Settings".into());
    }
    let repo_path = repo_path(repo);
    let states = if all { ALL_STATES } else { "&state=OPEN" };
    // Lists leave out reviewers and participants unless asked; `next` links keep `fields`.
    let mut path = format!(
        "/repositories/{repo_path}/pullrequests?sort=-updated_on&pagelen={page_size}{states}\
         &fields=%2Bvalues.reviewers,%2Bvalues.participants"
    );
    if assigned_to_me {
        let query = format!(
            "(reviewers.account_id=\"{account_id}\" OR author.account_id=\"{account_id}\")"
        );
        path.push_str(&format!("&q={}", encode_component(&query)));
    }
    let (rows, _) = bitbucket_get_values(config, &path, limit as usize)
        .map_err(|error| format!("Bitbucket pull requests for {repo}: {error}"))?;
    parse_pr_list(
        &json!({ "values": rows }),
        repo,
        assigned_to_me.then_some(account_id),
    )
}

/// Phones ask for the branch's pull request every 10 seconds.
const BRANCH_PR_TTL: Duration = Duration::from_secs(60);
type BranchPrs = HashMap<(PathBuf, String, String), (Instant, Option<Pr>)>;
static BRANCH_PRS: LazyLock<Mutex<BranchPrs>> = LazyLock::new(Default::default);

/// The pull request for `branch` of `repo`: the open one, or else the newest.
/// None when Bitbucket is not connected or does not answer. A failure is kept
/// like an answer, so polling does not press on against the request limit.
pub(crate) fn branch_pr(app: &Path, repo: &str, branch: &str, polled: bool) -> Option<Pr> {
    let config = read_config(app).ok()??;
    let key = (app.to_path_buf(), repo.to_string(), branch.to_string());
    if polled {
        let recent = BRANCH_PRS.lock().ok()?.get(&key).cloned();
        if let Some((_, pr)) = recent.filter(|(at, _)| at.elapsed() < BRANCH_PR_TTL) {
            return pr;
        }
    }
    let asked = Instant::now();
    let pr = branch_pr_for(&config, repo, branch, None).ok().flatten();
    let mut recent = BRANCH_PRS.lock().ok()?;
    recent.retain(|_, (at, _)| at.elapsed() < BRANCH_PR_TTL);
    // A pull request created since `asked` is newer than this answer.
    if recent.get(&key).is_none_or(|(at, _)| *at <= asked) {
        recent.insert(key, (Instant::now(), pr.clone()));
    }
    pr
}

/// Create a pull request from `head` into `base`, both in `repo`, and return
/// its URL. Like `gh`, refuses when one is already open between them.
pub(crate) fn create_pr(
    app: &Path,
    repo: &str,
    title: &str,
    body: &str,
    base: &str,
    head: &str,
) -> Result<String, String> {
    let config = require_config(app)?;
    let existing = branch_pr_for(&config, repo, head, Some(base))?;
    if let Some(open) = existing.filter(|pr| pr.state == "open") {
        return Err(format!(
            "A pull request for branch \"{head}\" into branch \"{base}\" already exists:\n{}",
            open.url
        ));
    }
    let created = bitbucket_post_json(
        &config,
        &format!("/repositories/{}/pullrequests", repo_path(repo)),
        json!({
            "title": title,
            "description": body,
            "source": { "branch": { "name": head } },
            "destination": { "branch": { "name": base } },
        }),
    )
    .and_then(|response| {
        parse_pr(&response.value, repo, None)
            .ok_or_else(|| "Bitbucket did not return the new pull request".to_string())
    });
    if let Ok(mut recent) = BRANCH_PRS.lock() {
        let key = (app.to_path_buf(), repo.to_string(), head.to_string());
        match &created {
            Ok(pr) => recent.insert(key, (Instant::now(), Some(branch_status(pr)))),
            // Bitbucket may have created it even when its answer was lost.
            Err(_) => recent.remove(&key),
        };
    }
    created.map(|pr| pr.url)
}

fn branch_status(pr: &BitbucketWorkItem) -> Pr {
    Pr {
        number: pr.number,
        title: pr.title.clone(),
        url: pr.url.clone(),
        state: pr.state.clone(),
    }
}

/// `base` narrows it to pull requests into that branch.
fn branch_pr_for(
    config: &BitbucketConfig,
    repo: &str,
    branch: &str,
    base: Option<&str>,
) -> Result<Option<Pr>, String> {
    // An unescaped quote ends the string, and Bitbucket answers 400.
    let escape = |name: &str| name.replace('\\', r"\\").replace('"', r#"\""#);
    let branch = escape(branch);
    // `=` minds case, which a remote URL need not match. `~` does not, but also
    // finds longer names, so the rows are checked below.
    let mut query =
        format!("source.branch.name=\"{branch}\" AND source.repository.full_name~\"{repo}\"");
    if let Some(base) = base {
        query += &format!(" AND destination.branch.name=\"{}\"", escape(base));
    }
    let path = format!(
        "/repositories/{}/pullrequests?sort=-created_on&pagelen={MAX_PR_PAGE}{ALL_STATES}\
         &fields=values.id,values.title,values.state,values.links.html.href,\
         values.source.repository.full_name&q={}",
        repo_path(repo),
        encode_component(&query)
    );
    let mut value = bitbucket_get(config, &path)?.value;
    if let Some(rows) = value.get_mut("values").and_then(Value::as_array_mut) {
        rows.retain(|row| {
            row.pointer("/source/repository/full_name")
                .and_then(Value::as_str)
                .is_some_and(|source| source.eq_ignore_ascii_case(repo))
        });
    }
    let prs = parse_pr_list(&value, repo, None)?;
    let open = prs.iter().find(|pr| pr.state == "open");
    Ok(open.or(prs.first()).map(branch_status))
}

fn bitbucket_work_item_details_for(
    config: &BitbucketConfig,
    repo: &str,
    kind: &str,
    number: i64,
) -> Result<BitbucketWorkItemDetails, String> {
    validate_item(kind, number)?;
    let response = bitbucket_get(config, &item_path(repo, number))?;
    parse_work_item_details(&response.value)
}

fn bitbucket_work_item_thread_for(
    config: &BitbucketConfig,
    repo: &str,
    kind: &str,
    number: i64,
) -> Result<BitbucketWorkItemThread, String> {
    validate_item(kind, number)?;
    let path = format!(
        "{}/comments?sort=-created_on&pagelen=100",
        item_path(repo, number)
    );
    let response = bitbucket_get(config, &path)?;
    // Branches and review state come from the details, which are always read
    // alongside; reading the pull request again here would waste a request.
    parse_work_item_thread(&response.value, response.has_next_page)
}

fn bitbucket_work_item_comment_for(
    config: &BitbucketConfig,
    repo: &str,
    kind: &str,
    number: i64,
    body: &str,
) -> Result<String, String> {
    validate_item(kind, number)?;
    let body = body.trim();
    if body.is_empty() {
        return Err("Comment cannot be empty".into());
    }
    let path = format!("{}/comments", item_path(repo, number));
    let response = bitbucket_post_json(config, &path, json!({ "content": { "raw": body } }))?;
    Ok(response
        .value
        .pointer("/links/html/href")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| web_url(repo, number)))
}

fn bitbucket_pr_diff_for(
    config: &BitbucketConfig,
    repo: &str,
    number: i64,
) -> Result<BitbucketPrDiff, String> {
    validate_item("pr", number)?;
    let base = item_path(repo, number);
    let stat = bitbucket_get(config, &format!("{base}/diffstat?pagelen=100"))?;
    let (patch, patch_truncated) = bitbucket_get_text(config, &format!("{base}/diff"))?;
    parse_pr_diff(&stat.value, &patch, stat.has_next_page || patch_truncated)
}

/// Build and CI results Bitbucket attaches to the pull request's head commit:
/// Pipelines and third-party builds such as SonarCloud.
fn bitbucket_pr_checks_for(
    config: &BitbucketConfig,
    repo: &str,
    number: i64,
) -> Result<BitbucketPrChecks, String> {
    validate_item("pr", number)?;
    let (rows, truncated) = bitbucket_get_values(
        config,
        &format!(
            "{}/statuses?pagelen=100&sort=-updated_on",
            item_path(repo, number)
        ),
        MAX_LISTED_ROWS,
    )?;
    if truncated {
        return Err("Bitbucket returned too many build statuses to summarize".into());
    }
    parse_pr_checks(&json!({ "values": rows }))
}

/// What a merge dialog needs before anyone confirms.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MergeOptions {
    /// Bitbucket's own names, such as `rebase_fast_forward`.
    pub strategies: Vec<String>,
    pub default_strategy: String,
    /// Why Bitbucket would refuse the merge now, one sentence each.
    pub blockers: Vec<String>,
    /// A required check has no result yet, so the merge can still be refused.
    pub unfinished: bool,
    /// Set when the checks could not be read: then nothing is known about them.
    pub checks_error: Option<String>,
}

pub fn merge_options(app: &Path, repo: &str, number: i64) -> Result<MergeOptions, String> {
    let config = require_config(app)?;
    merge_options_for(&config, &validate_repo(repo)?, number)
}

fn merge_options_for(
    config: &BitbucketConfig,
    repo: &str,
    number: i64,
) -> Result<MergeOptions, String> {
    validate_item("pr", number)?;
    let path = item_path(repo, number);
    // Bitbucket leaves both fields out unless asked.
    let pr = bitbucket_get(
        config,
        &format!(
            "{path}?fields=destination.branch.merge_strategies,\
             destination.branch.default_merge_strategy"
        ),
    )?
    .value;
    let strategies: Vec<String> = pr
        .pointer("/destination/branch/merge_strategies")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|name| name.as_str().map(str::to_string))
        .collect();
    let first = strategies
        .first()
        .ok_or("Bitbucket did not say how this pull request can be merged")?;
    let default_strategy = pr
        .pointer("/destination/branch/default_merge_strategy")
        .and_then(Value::as_str)
        .filter(|name| strategies.iter().any(|strategy| strategy == name))
        .unwrap_or(first)
        .to_string();
    let checks = bitbucket_get_values(
        config,
        &format!("{path}/mergeability/checks"),
        MAX_LISTED_ROWS,
    )
    .and_then(|(rows, _)| parse_merge_checks(&rows));
    let (blockers, unfinished, checks_error) = match checks {
        Ok((blockers, unfinished)) => (blockers, unfinished, None),
        Err(error) => (vec![], false, Some(error)),
    };
    Ok(MergeOptions {
        strategies,
        default_strategy,
        blockers,
        unfinished,
        checks_error,
    })
}

/// The checks that block the merge, and whether a required one is undecided.
fn parse_merge_checks(rows: &[Value]) -> Result<(Vec<String>, bool), String> {
    let mut blockers = Vec::new();
    let mut unfinished = false;
    for row in rows {
        // A failed check does not always block, so only `blocking` counts.
        let blocking = row
            .get("blocking")
            .and_then(Value::as_bool)
            .ok_or("Bitbucket returned a merge check without a result")?;
        if blocking {
            blockers.push(blocker_text(row));
        } else if row.get("required").and_then(Value::as_bool) == Some(true) {
            unfinished |= matches!(
                string_field(row, "status").as_deref(),
                Some("PENDING" | "UNKNOWN")
            );
        }
    }
    Ok((blockers, unfinished))
}

fn blocker_text(row: &Value) -> String {
    let text = |path: &str| row.pointer(path).and_then(Value::as_str).unwrap_or("");
    let number = |path: &str| {
        row.pointer(path)
            .and_then(Value::as_i64)
            .map_or("?".to_string(), |number| number.to_string())
    };
    let (check, kind) = (text("/type"), text("/check/kind"));
    match (check, kind) {
        ("pullrequest_state_check", _) if text("/state") == "DRAFT" => {
            "The pull request is a draft.".into()
        }
        ("pullrequest_state_check", _) => {
            "The pull request is not open, or is already in a merge queue.".into()
        }
        ("current_user_permission_check", _) => {
            "You do not have permission to merge this pull request.".into()
        }
        ("git_mergeability_check", _) if text("/reason") == "conflicts" => {
            "The pull request has merge conflicts.".into()
        }
        ("git_mergeability_check", _) => "Git cannot merge these branches.".into(),
        ("merge_queue_check", _) => "The merge queue does not accept this pull request.".into(),
        (_, "minimum_approvals") => format!(
            "Approvals: {} of {}.",
            number("/observed/approval_count"),
            number("/requirement/minimum_approvals")
        ),
        (_, "minimum_successful_builds") => format!(
            "Successful builds: {} of {}.",
            number("/observed/successful_build_count"),
            number("/requirement/minimum_successful_builds")
        ),
        (_, "no_changes_requested") => "A reviewer requested changes.".into(),
        (_, "failed_builds") => "A build failed.".into(),
        (_, "in_progress_builds") => "A build is still running.".into(),
        (_, "resolved_tasks") => format!(
            "Unresolved tasks: {}.",
            number("/observed/unresolved_task_count")
        ),
        _ => {
            let name = [text("/check/name"), kind, check]
                .into_iter()
                .find(|name| !name.is_empty())
                .unwrap_or("merge check")
                .replace('_', " ");
            match text("/message").trim() {
                "" => format!("Not passed: {name}."),
                message => format!("{name}: {message}"),
            }
        }
    }
}

/// Runs `close`, `draft`, `ready` or `merge:<strategy>` and returns the pull
/// request as it is afterwards. One that is still open after a merge has a
/// merge that Bitbucket did not confirm yet.
pub fn pr_action(
    app: &Path,
    repo: &str,
    number: i64,
    action: &str,
) -> Result<BitbucketWorkItem, String> {
    let config = require_config(app)?;
    let repo = validate_repo(repo)?;
    validate_item("pr", number)?;
    let result = match action {
        "close" => bitbucket_post_json(
            &config,
            &format!("{}/decline", item_path(&repo, number)),
            json!({}),
        )
        .and_then(|response| returned_pr(&response.value, &repo)),
        "draft" | "ready" => set_draft(&config, &repo, number, action == "draft"),
        _ => match action
            .strip_prefix("merge:")
            .filter(|name| !name.is_empty())
        {
            Some(strategy) => merge_pr(&config, &repo, number, strategy, &MERGE_POLLS),
            None => return Err("Unknown Bitbucket pull request action".into()),
        },
    };
    // Also after an error: Bitbucket may have acted when its answer was lost.
    if let Ok(mut recent) = BRANCH_PRS.lock() {
        recent.retain(|(of_app, of_repo, _), (_, pr)| {
            of_app != app
                || !of_repo.eq_ignore_ascii_case(&repo)
                || pr.as_ref().is_none_or(|pr| pr.number != number)
        });
    }
    result
}

fn returned_pr(value: &Value, repo: &str) -> Result<BitbucketWorkItem, String> {
    parse_pr(value, repo, None).ok_or_else(|| "Bitbucket did not return the pull request".into())
}

/// Atlassian does not document what a PUT does to fields it leaves out, so
/// everything it could change is read first and sent back as it was.
fn set_draft(
    config: &BitbucketConfig,
    repo: &str,
    number: i64,
    draft: bool,
) -> Result<BitbucketWorkItem, String> {
    let path = item_path(repo, number);
    let mut pr = bitbucket_get(
        config,
        &format!(
            "{path}?fields=title,description,close_source_branch,reviewers.uuid,\
             destination.branch.name"
        ),
    )?
    .value;
    let complete = pr["title"].is_string()
        && pr["description"].is_string()
        && pr["close_source_branch"].is_boolean()
        && pr["destination"]["branch"]["name"].is_string()
        && pr["reviewers"]
            .as_array()
            .is_some_and(|people| people.iter().all(|person| person["uuid"].is_string()));
    if !complete {
        return Err(
            "Bitbucket did not return the whole pull request, so it was not changed".into(),
        );
    }
    pr["draft"] = draft.into();
    let response = read_response(send_json(config, "PUT", &path, pr))?;
    let updated = returned_pr(&response.value, repo)?;
    if updated.draft != draft {
        return Err("Bitbucket did not change the draft state".into());
    }
    Ok(updated)
}

/// Waits between reads of a running merge: a minute, in seven requests.
const MERGE_POLLS: [Duration; 7] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(3),
    Duration::from_secs(5),
    Duration::from_secs(9),
    Duration::from_secs(15),
    Duration::from_secs(25),
];

fn merge_pr(
    config: &BitbucketConfig,
    repo: &str,
    number: i64,
    strategy: &str,
    polls: &[Duration],
) -> Result<BitbucketWorkItem, String> {
    let path = item_path(repo, number);
    // `async` answers at once with a task. Waiting for the merge itself could
    // outlast HTTP_TIMEOUT and leave its result unknown.
    let answer = send_json(
        config,
        "POST",
        &format!("{path}/merge?async=true"),
        json!({
            "type": "pullrequest",
            "merge_strategy": strategy,
            // Left out, Bitbucket does what the author chose for the branch.
            "close_source_branch": false,
        }),
    );
    let task = answer
        .as_ref()
        .ok()
        .and_then(|response| merge_task_path(config, response.header("Location")?));
    if let Some(pr) = merge_answer(answer, repo)? {
        return Ok(pr);
    }
    // From here the merge may be running, so it is only read, never resent.
    if let Some(task) = task {
        for wait in polls {
            std::thread::sleep(*wait);
            let answer = get_following_redirects(config, &task, "application/json");
            match &answer {
                // Only these say how the merge itself went.
                Err(ureq::Error::Status(400 | 409, _)) => {}
                Ok(response) if response.status() == 200 => {}
                Err(ureq::Error::Status(429, _)) => break,
                _ => continue,
            }
            if let Some(pr) = merge_answer(answer, repo)? {
                return Ok(pr);
            }
        }
    }
    bitbucket_get(config, &path)
        .and_then(|response| returned_pr(&response.value, repo))
        .map_err(|_| {
            "Bitbucket has not confirmed the merge. It may still be running, so check the pull request before you merge again.".into()
        })
}

/// The merged pull request, None while the outcome is not known, or why
/// Bitbucket did not merge. Reads the answers to the merge and to its task.
fn merge_answer(
    answer: Result<ureq::Response, ureq::Error>,
    repo: &str,
) -> Result<Option<BitbucketWorkItem>, String> {
    use ureq::ErrorKind::{ConnectionFailed, Dns};
    let response = match answer {
        Ok(response) if (200..300).contains(&response.status()) => response,
        Err(ureq::Error::Status(409, _)) => {
            return Err("A branch changed while Bitbucket was merging, so nothing was merged. Review the changes and try again.".into());
        }
        // Lost on the way back, or Bitbucket gave up waiting for itself. A 503
        // is a refusal: the merge queue could not be read.
        Err(ureq::Error::Status(status, _)) if status >= 500 && status != 503 => return Ok(None),
        Err(ureq::Error::Transport(error)) if !matches!(error.kind(), Dns | ConnectionFailed) => {
            return Ok(None);
        }
        refused => return read_response(refused).map(|_| None),
    };
    let body = response.into_string().unwrap_or_default();
    if let Some(reason) = error_text(&body) {
        return Err(reason);
    }
    let value: Value = serde_json::from_str(&body).unwrap_or_default();
    let pr = value.get("merge_result").unwrap_or(&value);
    Ok(parse_pr(pr, repo, None).filter(|pr| pr.state == "merged"))
}

/// The API path of a merge task. None for a URL that is not on the configured
/// API, so credentials never leave it.
fn merge_task_path(config: &BitbucketConfig, location: &str) -> Option<String> {
    let location = location.trim();
    let url = if location.starts_with('/') {
        format!("{}{location}", origin(config.api_base()))
    } else {
        location.to_string()
    };
    url.strip_prefix(config.api_base())
        .filter(|path| path.starts_with('/'))
        .map(str::to_string)
}

const PIPELINES_SCOPE: &str = "read:pipeline:bitbucket";

fn missing_pipelines_scope_notice() -> String {
    format!(
        "Build steps need the {PIPELINES_SCOPE} scope. Atlassian API tokens cannot be changed after they are created, so create a new token that includes it, then reconnect in Settings."
    )
}

/// Both 403 shapes from `read_response` mean the token cannot do this.
fn is_scope_error(message: &str) -> bool {
    message.starts_with("Bitbucket API token is missing a required scope")
        || message.starts_with("Bitbucket denied access")
}

/// Steps of one Pipelines build, found from the build number in its status
/// URL. A token without the Pipelines scope is not an error: the row still
/// expands and says what to add.
fn bitbucket_build_details_for(
    config: &BitbucketConfig,
    repo: &str,
    build: &str,
) -> Result<BitbucketBuildDetails, String> {
    let number: i64 = build
        .parse()
        .ok()
        .filter(|number| *number > 0)
        .ok_or_else(|| "Invalid Bitbucket build number".to_string())?;
    let notice = |text: String| BitbucketBuildDetails {
        steps: Vec::new(),
        annotations: Vec::new(),
        notice: Some(text),
    };
    let steps_path = |pipeline: &str| {
        format!(
            "/repositories/{}/pipelines/{}/steps/?pagelen=100",
            repo_path(repo),
            encode_component(pipeline)
        )
    };
    let direct = steps_path(&number.to_string());
    let first = match get_following_redirects(config, &direct, "application/json") {
        // Taking a build number here is undocumented, so keep a way around it.
        Err(ureq::Error::Status(400 | 404, _)) => match find_pipeline_uuid(config, repo, number) {
            Ok((Some(uuid), _)) => bitbucket_get(config, &steps_path(&uuid)),
            Ok((None, true)) => {
                return Ok(notice(
                    "Couldn't find this build among the most recent pipelines.".into(),
                ))
            }
            Ok((None, false)) => {
                return Ok(notice("Bitbucket has no steps for this build.".into()))
            }
            Err(error) => Err(error),
        },
        result => read_response(result),
    };
    match first.and_then(|first| collect_values(config, first, MAX_LISTED_ROWS)) {
        Ok((rows, truncated)) => {
            let mut details = parse_build_steps(&json!({ "values": rows }))?;
            if truncated {
                details.notice = Some("Showing the first steps of a very large build.".into());
            }
            Ok(details)
        }
        Err(error) if is_scope_error(&error) => Ok(notice(missing_pipelines_scope_notice())),
        Err(error) => Err(error),
    }
}

/// Bitbucket identifies pipelines by UUID, but status URLs only carry the
/// build number. Try the number directly, then look through recent pipelines.
/// The flag reports that the search was cut short before finding a match.
fn find_pipeline_uuid(
    config: &BitbucketConfig,
    repo: &str,
    number: i64,
) -> Result<(Option<String>, bool), String> {
    let base = format!("/repositories/{}/pipelines", repo_path(repo));
    match get_following_redirects(config, &format!("{base}/{number}"), "application/json") {
        // Not addressable by number here; fall through to the list.
        Err(ureq::Error::Status(400 | 404, _)) => {}
        result => {
            if let Some(uuid) = pipeline_uuid_for(&read_response(result)?.value, number) {
                return Ok((Some(uuid), false));
            }
        }
    }
    let (rows, truncated) = bitbucket_get_values(
        config,
        &format!("{base}/?sort=-created_on&pagelen=100"),
        MAX_LISTED_ROWS,
    )?;
    let uuid = rows.iter().find_map(|row| pipeline_uuid_for(row, number));
    let truncated = uuid.is_none() && truncated;
    Ok((uuid, truncated))
}

fn pipeline_uuid_for(row: &Value, number: i64) -> Option<String> {
    if row.get("build_number").and_then(Value::as_i64) != Some(number) {
        return None;
    }
    string_field(row, "uuid").filter(|uuid| !uuid.is_empty())
}

fn parse_build_steps(value: &Value) -> Result<BitbucketBuildDetails, String> {
    let rows = value
        .get("values")
        .and_then(Value::as_array)
        .ok_or_else(|| "Bitbucket did not return build steps".to_string())?;
    let steps = rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let name = string_field(row, "name")
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| format!("Step {}", index + 1));
            let phase = row
                .pointer("/state/name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let result = row
                .pointer("/state/result/name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let state = match (phase, result) {
                (_, "SUCCESSFUL") => "pass",
                (_, "FAILED" | "ERROR") => "fail",
                (_, "STOPPED" | "EXPIRED") => "cancel",
                (_, "NOT_RUN") => "skipping",
                ("PENDING" | "IN_PROGRESS" | "PAUSED", _) => "pending",
                _ => "unknown",
            };
            BitbucketBuildStep {
                name,
                state: state.into(),
                started_at: string_field(row, "started_on"),
                completed_at: string_field(row, "completed_on"),
            }
        })
        .collect();
    Ok(BitbucketBuildDetails {
        steps,
        annotations: Vec::new(),
        notice: None,
    })
}

fn parse_pr_checks(value: &Value) -> Result<BitbucketPrChecks, String> {
    let rows = value
        .get("values")
        .and_then(Value::as_array)
        .ok_or_else(|| "Bitbucket did not return build statuses".to_string())?;
    let commit = |row: &Value| {
        row.pointer("/commit/hash")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let head_oid = rows.first().map(commit).unwrap_or_default();
    let mut seen = std::collections::HashSet::new();
    let mut checks = Vec::new();
    // Newest first, so the first row per key is the current result. A push
    // between two pages must not mix the builds of two commits.
    for row in rows.iter().filter(|row| commit(row) == head_oid) {
        let name = string_field(row, "name")
            .filter(|name| !name.is_empty())
            .or_else(|| string_field(row, "key"))
            .unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        let key = string_field(row, "key").unwrap_or_else(|| name.clone());
        if !seen.insert(key) {
            continue;
        }
        let state = match string_field(row, "state").unwrap_or_default().as_str() {
            "SUCCESSFUL" => "pass",
            "FAILED" => "fail",
            "INPROGRESS" => "pending",
            "STOPPED" => "cancel",
            _ => "unknown",
        };
        checks.push(BitbucketPrCheck {
            name,
            workflow: String::new(),
            state: state.into(),
            url: string_field(row, "url").filter(|url| !url.is_empty()),
            started_at: string_field(row, "created_on"),
            completed_at: if state == "pending" {
                None
            } else {
                string_field(row, "updated_on")
            },
        });
    }
    Ok(BitbucketPrChecks { head_oid, checks })
}

fn validate_kind(kind: &str) -> Result<(), String> {
    if kind == "pr" {
        Ok(())
    } else {
        Err("Unsupported Bitbucket task kind".into())
    }
}

fn validate_item(kind: &str, number: i64) -> Result<(), String> {
    validate_kind(kind)?;
    if number <= 0 {
        return Err("Invalid Bitbucket item number".into());
    }
    Ok(())
}

fn repo_path(repo: &str) -> String {
    repo.split('/')
        .map(encode_component)
        .collect::<Vec<_>>()
        .join("/")
}

fn item_path(repo: &str, number: i64) -> String {
    format!("/repositories/{}/pullrequests/{number}", repo_path(repo))
}

fn web_url(repo: &str, number: i64) -> String {
    format!("https://{BITBUCKET_HOST}/{repo}/pull-requests/{number}")
}

fn validate_repo(repo: &str) -> Result<String, String> {
    let repo = repo.trim();
    if valid_repo_path(repo) {
        Ok(repo.to_string())
    } else {
        Err("Invalid Bitbucket repository".into())
    }
}

fn valid_repo_path(path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    parts.len() == 2
        && parts.iter().all(|part| {
            !part.is_empty()
                && *part != "."
                && *part != ".."
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        })
}

fn parse_pr_list(
    value: &Value,
    repo: &str,
    attention_for: Option<&str>,
) -> Result<Vec<BitbucketWorkItem>, String> {
    let rows = value
        .get("values")
        .and_then(Value::as_array)
        .ok_or_else(|| "Bitbucket did not return pull requests".to_string())?;
    Ok(rows
        .iter()
        .filter_map(|row| parse_pr(row, repo, attention_for))
        .collect())
}

fn parse_pr(row: &Value, repo: &str, attention_for: Option<&str>) -> Option<BitbucketWorkItem> {
    let number = row.get("id").and_then(Value::as_i64)?;
    if number <= 0 {
        return None;
    }
    let reviewers = people(row.get("reviewers"));
    let attention_reason = match attention_for {
        Some(account_id)
            if row
                .get("reviewers")
                .and_then(Value::as_array)
                .is_some_and(|rows| {
                    rows.iter()
                        .any(|r| string_field(r, "account_id").as_deref() == Some(account_id))
                })
                && !has_reviewed(row, account_id) =>
        {
            "review_requested"
        }
        Some(account_id)
            if row
                .get("author")
                .and_then(|author| string_field(author, "account_id"))
                .as_deref()
                == Some(account_id) =>
        {
            "authored"
        }
        _ => "",
    };
    Some(BitbucketWorkItem {
        kind: "pr".into(),
        number,
        title: string_field(row, "title").unwrap_or_default(),
        url: row
            .pointer("/links/html/href")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| web_url(repo, number)),
        state: normalize_state(&string_field(row, "state").unwrap_or_default()),
        updated_at: string_field(row, "updated_on").unwrap_or_default(),
        labels: Vec::new(),
        assignees: reviewers,
        draft: row.get("draft").and_then(Value::as_bool).unwrap_or(false),
        repo: repo.into(),
        attention_reason: attention_reason.into(),
    })
}

pub(super) fn parse_work_item_details(value: &Value) -> Result<BitbucketWorkItemDetails, String> {
    if !value.is_object() {
        return Err("Bitbucket did not return that item".into());
    }
    let author = person(value.get("author"));
    let branch = |side: &str| {
        value
            .pointer(&format!("/{side}/branch/name"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let source = value.pointer("/source/repository/full_name");
    Ok(BitbucketWorkItemDetails {
        body: value
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        author: author.as_ref().map(|a| a.login.clone()).unwrap_or_default(),
        author_avatar_url: author.map(|a| a.avatar_url).unwrap_or_default(),
        base_ref_name: branch("destination"),
        head_ref_name: branch("source"),
        // A deleted fork has no source repository.
        fork: source.is_none() || source != value.pointer("/destination/repository/full_name"),
        review_decision: review_decision(value),
    })
}

fn participants(pr: &Value) -> impl Iterator<Item = &Value> {
    pr.get("participants")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn approved(participant: &Value) -> bool {
    participant
        .get("approved")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || string_field(participant, "state").as_deref() == Some("approved")
}

fn requested_changes(participant: &Value) -> bool {
    string_field(participant, "state").as_deref() == Some("changes_requested")
}

fn has_reviewed(pr: &Value, account_id: &str) -> bool {
    participants(pr).any(|p| {
        p.pointer("/user/account_id").and_then(Value::as_str) == Some(account_id)
            && (approved(p) || requested_changes(p))
    })
}

fn review_decision(pr: &Value) -> String {
    let reviewers: Vec<&Value> = participants(pr)
        .filter(|p| string_field(p, "role").as_deref() == Some("REVIEWER"))
        .collect();
    let total = reviewers.len();
    let approvals = reviewers.iter().filter(|p| approved(p)).count();
    if reviewers.iter().any(|p| requested_changes(p)) {
        "CHANGES_REQUESTED".into()
    } else if total == 0 {
        String::new()
    } else if approvals == total {
        "APPROVED".into()
    } else if approvals > 0 {
        format!("{approvals} of {total} approved")
    } else {
        "REVIEW_REQUIRED".into()
    }
}

fn parse_work_item_thread(
    value: &Value,
    has_next_page: bool,
) -> Result<BitbucketWorkItemThread, String> {
    let rows = value
        .get("values")
        .and_then(Value::as_array)
        .ok_or_else(|| "Bitbucket did not return comments".to_string())?;
    // Replies point at their parent, possibly through several levels; fold
    // them under the top-level comment so the UI shows one flat reply list.
    let parent_of = |row: &Value| row.pointer("/parent/id").and_then(Value::as_i64);
    let by_id: std::collections::HashMap<i64, &Value> = rows
        .iter()
        .filter_map(|row| Some((row.get("id").and_then(Value::as_i64)?, row)))
        .collect();
    let root_of = |row: &Value| {
        let mut current = row;
        for _ in 0..32 {
            match parent_of(current).and_then(|id| by_id.get(&id)) {
                Some(parent) => current = parent,
                None => break,
            }
        }
        current.get("id").and_then(Value::as_i64)
    };

    let mut roots: Vec<BitbucketWorkItemComment> = Vec::new();
    let mut replies: Vec<(i64, BitbucketWorkItemComment)> = Vec::new();
    // The API returns newest first; walk oldest first.
    for row in rows.iter().rev() {
        if row.get("deleted").and_then(Value::as_bool).unwrap_or(false) {
            continue;
        }
        let Some(id) = row.get("id").and_then(Value::as_i64) else {
            continue;
        };
        let body = row
            .pointer("/content/raw")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if body.is_empty() {
            continue;
        }
        let author = person(row.get("user"));
        let root = root_of(row).unwrap_or(id);
        let inline = row.get("inline").filter(|value| value.is_object());
        let comment = BitbucketWorkItemComment {
            id: id.to_string(),
            kind: "comment".into(),
            author: author.as_ref().map(|a| a.login.clone()).unwrap_or_default(),
            author_avatar_url: author.map(|a| a.avatar_url).unwrap_or_default(),
            body,
            created_at: string_field(row, "created_on").unwrap_or_default(),
            url: row
                .pointer("/links/html/href")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            state: String::new(),
            path: inline
                .and_then(|inline| string_field(inline, "path"))
                .unwrap_or_default(),
            line: inline.and_then(|inline| {
                inline
                    .get("to")
                    .and_then(Value::as_i64)
                    .or_else(|| inline.get("from").and_then(Value::as_i64))
            }),
            resolved: row.get("resolution").is_some_and(|value| !value.is_null()),
            thread_id: root.to_string(),
            replies: Vec::new(),
        };
        if root == id {
            roots.push(comment);
        } else {
            replies.push((root, comment));
        }
    }
    for (root, reply) in replies {
        match roots
            .iter_mut()
            .find(|comment| comment.id == root.to_string())
        {
            Some(parent) => parent.replies.push(reply),
            // The parent fell outside this page; keep the reply visible.
            None => roots.push(reply),
        }
    }
    roots.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    Ok(BitbucketWorkItemThread {
        comments: roots,
        truncated: has_next_page,
        review_decision: String::new(),
        base_ref_name: String::new(),
        head_ref_name: String::new(),
    })
}

fn parse_pr_diff(stat: &Value, patch: &str, truncated: bool) -> Result<BitbucketPrDiff, String> {
    let rows = stat
        .get("values")
        .and_then(Value::as_array)
        .ok_or_else(|| "Bitbucket did not return pull request diffs".to_string())?;
    let mut files = Vec::new();
    let mut additions = 0;
    let mut deletions = 0;
    for row in rows {
        let path = row
            .pointer("/new/path")
            .and_then(Value::as_str)
            .or_else(|| row.pointer("/old/path").and_then(Value::as_str))
            .unwrap_or_default();
        if path.is_empty() {
            continue;
        }
        let added = row.get("lines_added").and_then(Value::as_i64).unwrap_or(0);
        let removed = row
            .get("lines_removed")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        additions += added;
        deletions += removed;
        files.push(BitbucketPrFile {
            path: path.to_string(),
            additions: added,
            deletions: removed,
        });
    }
    let (patch, cut) = cap_patch(patch);
    Ok(BitbucketPrDiff {
        additions,
        deletions,
        files,
        patch,
        truncated: truncated || cut,
    })
}

/// Trims an oversized patch back to the last whole file block.
fn cap_patch(patch: &str) -> (String, bool) {
    if patch.len() <= MAX_DIFF_BYTES {
        return (patch.to_string(), false);
    }
    let mut end = MAX_DIFF_BYTES;
    while !patch.is_char_boundary(end) {
        end -= 1;
    }
    let head = &patch[..end];
    let keep = head.rfind("\ndiff --git ").map(|at| at + 1).unwrap_or(0);
    (head[..keep].to_string(), true)
}

fn person(value: Option<&Value>) -> Option<BitbucketAssignee> {
    let value = value.filter(|value| value.is_object())?;
    let login = string_field(value, "nickname").or_else(|| string_field(value, "display_name"))?;
    if login.is_empty() {
        return None;
    }
    Some(BitbucketAssignee {
        login,
        avatar_url: value
            .pointer("/links/avatar/href")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    })
}

fn people(value: Option<&Value>) -> Vec<BitbucketAssignee> {
    value
        .and_then(Value::as_array)
        .map(|rows| rows.iter().filter_map(|row| person(Some(row))).collect())
        .unwrap_or_default()
}

fn normalize_state(state: &str) -> String {
    match state.trim().to_ascii_lowercase().as_str() {
        "new" | "open" | "on hold" | "reopened" => "open".into(),
        "declined" | "superseded" | "resolved" | "invalid" | "duplicate" | "wontfix" => {
            "closed".into()
        }
        other => other.into(),
    }
}

fn string_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(|value| value.trim().to_string())
}

struct BitbucketResponse {
    value: Value,
    has_next_page: bool,
}

fn basic_auth(config: &BitbucketConfig) -> String {
    let encoded = base64::engine::general_purpose::STANDARD
        .encode(format!("{}:{}", config.email, config.token));
    format!("Basic {encoded}")
}

fn bitbucket_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(HTTP_TIMEOUT)
        .redirects(0)
        .build()
}

fn bitbucket_get(config: &BitbucketConfig, path: &str) -> Result<BitbucketResponse, String> {
    read_response(get_following_redirects(config, path, "application/json"))
}

/// Collects `values` across pages by following `next`, stopping at `max_items`.
/// The flag reports that more rows existed than were returned.
fn bitbucket_get_values(
    config: &BitbucketConfig,
    path: &str,
    max_items: usize,
) -> Result<(Vec<Value>, bool), String> {
    collect_values(config, bitbucket_get(config, path)?, max_items)
}

/// `bitbucket_get_values` for a first page that was already read.
fn collect_values(
    config: &BitbucketConfig,
    mut response: BitbucketResponse,
    max_items: usize,
) -> Result<(Vec<Value>, bool), String> {
    let mut values: Vec<Value> = Vec::new();
    for page in 1..=MAX_PAGES {
        let rows = response
            .value
            .get("values")
            .and_then(Value::as_array)
            .ok_or_else(|| "Bitbucket returned an unexpected response".to_string())?;
        values.extend(rows.iter().cloned());
        let next = response
            .value
            .get("next")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|next| !next.is_empty());
        // The final page can overflow the limit too, so check before `next`.
        let over = values.len() > max_items;
        if over {
            values.truncate(max_items);
        }
        let Some(next) = next else {
            return Ok((values, over));
        };
        if values.len() >= max_items {
            return Ok((values, true));
        }
        if page == MAX_PAGES {
            break;
        }
        // Only follow pagination links on the configured API, so credentials
        // never leave it.
        match next.strip_prefix(config.api_base()) {
            Some(rest) => response = bitbucket_get(config, rest)?,
            None => return Err("Bitbucket returned an unexpected pagination link".into()),
        }
    }
    Err("Bitbucket returned too many pages".into())
}

/// `scheme://host[:port]` of a URL.
fn origin(url: &str) -> &str {
    let after_scheme = url.find("://").map(|at| at + 3).unwrap_or(0);
    match url[after_scheme..].find('/') {
        Some(end) => &url[..after_scheme + end],
        None => url,
    }
}

/// Bitbucket answers some endpoints (diff, diffstat) with a redirect to the
/// canonical URL. Follow it by hand so the credentials only ever go to the
/// API origin they were configured for.
// `ureq::Error` is large, but `read_response` consumes it directly.
#[allow(clippy::result_large_err)]
fn get_following_redirects(
    config: &BitbucketConfig,
    path: &str,
    accept: &str,
) -> Result<ureq::Response, ureq::Error> {
    let api_origin = origin(config.api_base()).to_string();
    let mut url = format!("{}{path}", config.api_base());
    let mut hops = 0;
    loop {
        let response = bitbucket_agent()
            .get(&url)
            .set("Authorization", &basic_auth(config))
            .set("Accept", accept)
            .set("User-Agent", USER_AGENT)
            .call()?;
        if !matches!(response.status(), 301 | 302 | 303 | 307 | 308) || hops >= 4 {
            return Ok(response);
        }
        let Some(location) = response.header("Location").map(str::trim) else {
            return Ok(response);
        };
        let next = if location.starts_with('/') {
            format!("{api_origin}{location}")
        } else {
            location.to_string()
        };
        if origin(&next) != api_origin {
            return Ok(response);
        }
        url = next;
        hops += 1;
    }
}

fn bitbucket_post_json(
    config: &BitbucketConfig,
    path: &str,
    body: Value,
) -> Result<BitbucketResponse, String> {
    read_response(send_json(config, "POST", path, body))
}

/// Sent once, and a redirect is not followed.
// `ureq::Error` is large, but its callers consume it directly.
#[allow(clippy::result_large_err)]
fn send_json(
    config: &BitbucketConfig,
    method: &str,
    path: &str,
    body: Value,
) -> Result<ureq::Response, ureq::Error> {
    let url = format!("{}{path}", config.api_base());
    bitbucket_agent()
        .request(method, &url)
        .set("Authorization", &basic_auth(config))
        .set("Accept", "application/json")
        .set("User-Agent", USER_AGENT)
        .set("Content-Type", "application/json")
        .send_string(&body.to_string())
}

/// Fetches a plain-text body such as a raw diff.
fn bitbucket_get_text(config: &BitbucketConfig, path: &str) -> Result<(String, bool), String> {
    let result = get_following_redirects(config, path, "text/plain");
    let response = match result {
        Ok(response) => response,
        Err(error) => return read_response(Err(error)).map(|_| (String::new(), false)),
    };
    // A blocked or exhausted redirect hands back the 3xx itself.
    if !(200..300).contains(&response.status()) {
        let status = response.status();
        let body = response.into_string().unwrap_or_default();
        return Err(bitbucket_http_error(status, &body));
    }
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take((MAX_DIFF_BYTES * 2 + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| "Bitbucket returned an unreadable response".to_string())?;
    let capped = bytes.len() > MAX_DIFF_BYTES * 2;
    if capped {
        bytes.truncate(MAX_DIFF_BYTES * 2);
    }
    Ok((String::from_utf8_lossy(&bytes).into_owned(), capped))
}

fn read_response(result: Result<ureq::Response, ureq::Error>) -> Result<BitbucketResponse, String> {
    let response = match result {
        Ok(response) => response,
        Err(ureq::Error::Status(401, _)) => {
            return Err("Bitbucket email or API token is invalid".into());
        }
        Err(ureq::Error::Status(403, response)) => {
            let body = response.into_string().unwrap_or_default();
            return Err(forbidden_error(&body));
        }
        Err(ureq::Error::Status(status, response)) => {
            let body = response.into_string().unwrap_or_default();
            return Err(bitbucket_http_error(status, &body));
        }
        Err(_) => return Err("Could not reach Bitbucket".into()),
    };
    let status = response.status();
    let body = response
        .into_string()
        .map_err(|_| "Bitbucket returned an unreadable response".to_string())?;
    if !(200..300).contains(&status) {
        return Err(bitbucket_http_error(status, &body));
    }
    let value: Value =
        serde_json::from_str(&body).map_err(|_| "Bitbucket returned invalid JSON".to_string())?;
    let has_next_page = value
        .get("next")
        .and_then(Value::as_str)
        .is_some_and(|next| !next.trim().is_empty());
    Ok(BitbucketResponse {
        value,
        has_next_page,
    })
}

/// Names the missing scopes when Bitbucket reports them, since a bare 403 is
/// otherwise indistinguishable from a bad token.
fn forbidden_error(body: &str) -> String {
    let required: Vec<String> = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|value| {
            value
                .pointer("/error/detail/required")
                .and_then(Value::as_array)
                .map(|scopes| {
                    scopes
                        .iter()
                        .filter_map(Value::as_str)
                        .map(|scope| match scope {
                            "account" => "read:user:bitbucket".to_string(),
                            other => other.to_string(),
                        })
                        .collect()
                })
        })
        .unwrap_or_default();
    if required.is_empty() {
        match error_text(body) {
            Some(text) => format!("Bitbucket denied access: {text}"),
            None => "Bitbucket denied access; check the API token's scopes".into(),
        }
    } else {
        format!(
            "Bitbucket API token is missing a required scope: {}",
            required.join(", ")
        )
    }
}

fn bitbucket_http_error(status: u16, body: &str) -> String {
    if status == 429 {
        return "Bitbucket's hourly request limit is reached. It frees up within the hour.".into();
    }
    error_text(body).unwrap_or_else(|| format!("Bitbucket request failed ({status})"))
}

/// Bitbucket's own explanation. The message can be a bare "Bad request", with
/// the reason only in `detail` or `fields`.
fn error_text(body: &str) -> Option<String> {
    let value: Value = serde_json::from_str(body).ok()?;
    let error = value.get("error")?;
    let mut lines: Vec<String> = ["message", "detail"]
        .iter()
        .filter_map(|key| string_field(error, key))
        .collect();
    let fields = error.get("fields").and_then(Value::as_object);
    for (field, reasons) in fields.into_iter().flatten() {
        for reason in reasons.as_array().into_iter().flatten() {
            let Some(reason) = reason.as_str() else {
                continue;
            };
            // The message often repeats a field's reason word for word.
            let line = format!("{field}: {reason}");
            if !lines.contains(&line) {
                lines.push(line);
            }
        }
    }
    lines.retain(|line| !line.is_empty());
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn encode_component(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(*byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

fn bitbucket_repo_for(root: &Path) -> Result<String, String> {
    let mut cmd = Command::new("git");
    crate::process::configure_child(&mut cmd);
    crate::scm::shell::apply_gui_env(&mut cmd);
    let output = cmd
        .args(["config", "--get-regexp", r"^remote\..*\.url$"])
        .current_dir(root)
        .output()
        .map_err(|_| "Could not run git".to_string())?;
    if !output.status.success() && output.status.code() != Some(1) {
        return Err("Could not read git remotes".into());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut matches = Vec::new();
    for line in stdout.lines() {
        let Some((name, remote)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        if let Some(repo) = repo_from_remote(remote.trim()) {
            matches.push((name == "remote.origin.url", repo));
        }
    }
    matches
        .iter()
        .find(|(origin, _)| *origin)
        .or_else(|| matches.first())
        .map(|(_, repo)| repo.clone())
        .ok_or_else(|| "No Bitbucket remote found".to_string())
}

/// Accepts `git@bitbucket.org:ws/repo.git`, `https://user@bitbucket.org/ws/repo.git`
/// and `ssh://git@bitbucket.org/ws/repo.git`.
pub(crate) fn repo_from_remote(remote: &str) -> Option<String> {
    let remote = remote.trim();
    let (authority, path) = if let Some((_, rest)) = remote.split_once("://") {
        let (authority, path) = rest.split_once('/')?;
        (authority.rsplit('@').next()?, path)
    } else {
        let (user_host, path) = remote.split_once(':')?;
        (user_host.rsplit('@').next()?, path)
    };
    let host = authority.split(':').next()?.to_ascii_lowercase();
    if host != BITBUCKET_HOST {
        return None;
    }
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    valid_repo_path(path).then(|| path.to_string())
}

fn config_path(app: &Path) -> Result<PathBuf, String> {
    Ok(app.join("bitbucket-config.json"))
}

fn read_config(app: &Path) -> Result<Option<BitbucketConfig>, String> {
    let path = config_path(app)?;
    match fs::read_to_string(path) {
        Ok(raw) => {
            let mut config: BitbucketConfig = serde_json::from_str(&raw)
                .map_err(|_| "Bitbucket settings are invalid".to_string())?;
            config.email = config.email.trim().to_string();
            config.token = config.token.trim().to_string();
            if config.token.is_empty() || config.email.is_empty() {
                Ok(None)
            } else {
                Ok(Some(config))
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

fn require_config(app: &Path) -> Result<BitbucketConfig, String> {
    read_config(app)?.ok_or_else(|| "Connect Bitbucket in Settings".to_string())
}

fn write_config(app: &Path, config: &BitbucketConfig) -> Result<(), String> {
    let path = config_path(app)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let value = serde_json::to_string(config).map_err(|error| error.to_string())?;
    write_secret_file(&path, &value)
}

fn delete_config(app: &Path) -> Result<(), String> {
    let path = config_path(app)?;
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

fn write_secret_file(path: &Path, value: &str) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .map_err(|error| error.to_string())?;
        file.write_all(value.as_bytes())
            .map_err(|error| error.to_string())?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        fs::write(path, value).map_err(|error| error.to_string())
    }
}

fn expand_home(input: &str) -> PathBuf {
    if input == "~" {
        return crate::scm::shell::dirs_home()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(input));
    }
    if let Some(rest) = input.strip_prefix("~/") {
        return crate::scm::shell::dirs_home()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("~"))
            .join(rest);
    }
    PathBuf::from(input)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipeline_links_are_scoped_to_the_repository_and_host() {
        assert_eq!(
            build_id(
                "https://bitbucket.org/acme/app/pipelines/results/12",
                "acme/app"
            ),
            Some("12".into())
        );
        assert_eq!(
            build_id(
                "https://bitbucket.org/acme/app/addon/pipelines/home#!/results/23",
                "acme/app"
            ),
            Some("23".into())
        );
        for url in [
            "https://evil.example/acme/app/pipelines/results/12",
            "https://bitbucket.org/acme/other/pipelines/results/12",
            "https://bitbucket.org/acme/app/pipelines/results/0",
            "https://sonarcloud.io/project/1",
        ] {
            assert_eq!(build_id(url, "acme/app"), None);
        }
    }

    #[test]
    fn parses_bitbucket_remotes() {
        for remote in [
            "git@bitbucket.org:acme/app.git",
            "https://nate@bitbucket.org/acme/app.git",
            "ssh://git@bitbucket.org/acme/app",
            "https://bitbucket.org/acme/app/",
        ] {
            assert_eq!(
                repo_from_remote(remote).as_deref(),
                Some("acme/app"),
                "{remote}"
            );
        }
        for remote in [
            "git@github.com:acme/app.git",
            "https://bitbucket.example.com/acme/app.git",
            "https://bitbucket.org/acme",
            "https://bitbucket.org/acme/app/extra",
            "https://bitbucket.org/acme/..",
        ] {
            assert_eq!(repo_from_remote(remote), None, "{remote}");
        }
    }

    #[test]
    fn parses_pull_requests_with_attention_reason() {
        let value = json!({ "values": [
            {
                "id": 7, "title": "Add thing", "state": "OPEN", "draft": true,
                "updated_on": "2026-01-02T03:04:05Z",
                "links": { "html": { "href": "https://bitbucket.org/acme/app/pull-requests/7" } },
                "author": { "account_id": "a1", "nickname": "ann" },
                "reviewers": [{ "account_id": "me", "nickname": "nate",
                    "links": { "avatar": { "href": "https://a/avatar.png" } } }]
            },
            { "id": 8, "title": "Mine", "state": "DECLINED",
              "author": { "account_id": "me", "nickname": "nate" }, "reviewers": [] },
            { "id": 9, "title": "Other", "state": "MERGED",
              "author": { "account_id": "a1" }, "reviewers": [] }
        ]});
        let items = parse_pr_list(&value, "acme/app", Some("me")).unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].attention_reason, "review_requested");
        assert!(items[0].draft);
        assert_eq!(items[0].state, "open");
        assert_eq!(items[0].assignees[0].login, "nate");
        assert_eq!(items[1].attention_reason, "authored");
        assert_eq!(items[1].state, "closed");
        assert_eq!(
            items[1].url,
            "https://bitbucket.org/acme/app/pull-requests/8"
        );
        assert_eq!(items[2].attention_reason, "");
        assert_eq!(items[2].state, "merged");
        let plain = parse_pr_list(&value, "acme/app", None).unwrap();
        assert!(plain.iter().all(|item| item.attention_reason.is_empty()));
    }

    #[test]
    fn review_is_requested_until_you_approve_or_request_changes() {
        let reason = |mine: Value, other: Value| {
            let row = json!({ "id": 7, "author": { "account_id": "a1" },
                "reviewers": [{ "account_id": "me" }, { "account_id": "b2" }],
                "participants": [
                    { "role": "REVIEWER", "user": { "account_id": "me" },
                      "approved": mine == "approved", "state": mine },
                    { "role": "REVIEWER", "user": { "account_id": "b2" },
                      "approved": other == "approved", "state": other }
                ] });
            parse_pr(&row, "acme/app", Some("me"))
                .unwrap()
                .attention_reason
        };
        assert_eq!(reason(Value::Null, json!("approved")), "review_requested");
        assert_eq!(reason(json!("approved"), Value::Null), "");
        assert_eq!(reason(json!("changes_requested"), Value::Null), "");
    }

    #[test]
    fn derives_review_decision_from_participants() {
        let pr = |participants: Value| {
            json!({ "author": { "nickname": "ann" },
                "source": { "branch": { "name": "feat" } },
                "destination": { "branch": { "name": "main" } },
                "participants": participants })
        };
        let approved = parse_work_item_details(&pr(
            json!([{ "role": "REVIEWER", "approved": true, "state": "approved" }]),
        ))
        .unwrap();
        assert_eq!(approved.review_decision, "APPROVED");
        assert_eq!(approved.head_ref_name, "feat");
        assert_eq!(approved.base_ref_name, "main");
        let changes = parse_work_item_details(&pr(json!([
            { "role": "REVIEWER", "approved": true },
            { "role": "REVIEWER", "approved": false, "state": "changes_requested" }
        ])))
        .unwrap();
        assert_eq!(changes.review_decision, "CHANGES_REQUESTED");
        let author_only =
            parse_work_item_details(&pr(json!([{ "role": "PARTICIPANT", "approved": true }])))
                .unwrap();
        assert_eq!(author_only.review_decision, "");
        let partial = parse_work_item_details(&pr(json!([
            { "role": "REVIEWER", "approved": true, "state": "approved" },
            { "role": "REVIEWER", "approved": false, "state": null },
            { "role": "PARTICIPANT", "approved": true, "state": "approved" }
        ])))
        .unwrap();
        assert_eq!(partial.review_decision, "1 of 2 approved");
        let waiting = parse_work_item_details(&pr(
            json!([{ "role": "REVIEWER", "approved": false, "state": null }]),
        ))
        .unwrap();
        assert_eq!(waiting.review_decision, "REVIEW_REQUIRED");
    }

    #[test]
    fn folds_replies_under_top_level_comments() {
        let value = json!({ "values": [
            { "id": 3, "parent": { "id": 2 }, "created_on": "2026-01-01T00:00:03Z",
              "content": { "raw": "deep reply" }, "user": { "nickname": "c" } },
            { "id": 2, "parent": { "id": 1 }, "created_on": "2026-01-01T00:00:02Z",
              "content": { "raw": "reply" }, "user": { "nickname": "b" } },
            { "id": 4, "deleted": true, "created_on": "2026-01-01T00:00:04Z",
              "content": { "raw": "gone" } },
            { "id": 1, "created_on": "2026-01-01T00:00:01Z",
              "content": { "raw": "top" }, "user": { "nickname": "a" },
              "inline": { "path": "src/lib.rs", "to": 12, "from": null },
              "resolution": { "type": "resolved" } }
        ]});
        let thread = parse_work_item_thread(&value, true).unwrap();
        assert!(thread.truncated);
        assert_eq!(thread.comments.len(), 1);
        let top = &thread.comments[0];
        assert_eq!(top.body, "top");
        assert_eq!(top.path, "src/lib.rs");
        assert_eq!(top.line, Some(12));
        assert!(top.resolved);
        assert_eq!(
            top.replies
                .iter()
                .map(|r| r.body.as_str())
                .collect::<Vec<_>>(),
            ["reply", "deep reply"]
        );
        assert!(top.replies.iter().all(|r| r.thread_id == "1"));
    }

    #[test]
    fn builds_diff_summary_and_caps_patch_at_file_boundary() {
        let stat = json!({ "values": [
            { "lines_added": 3, "lines_removed": 1, "new": { "path": "a.rs" } },
            { "lines_added": 0, "lines_removed": 5, "old": { "path": "b.rs" }, "new": null }
        ]});
        let diff = parse_pr_diff(&stat, "diff --git a/a.rs b/a.rs\n+x\n", false).unwrap();
        assert_eq!((diff.additions, diff.deletions), (3, 6));
        assert_eq!(diff.files[1].path, "b.rs");
        assert!(!diff.truncated);

        let block = format!("diff --git a/f b/f\n{}\n", "+x".repeat(1024));
        let patch = block.repeat(MAX_DIFF_BYTES / block.len() + 2);
        let (capped, cut) = cap_patch(&patch);
        assert!(cut);
        assert!(capped.len() <= MAX_DIFF_BYTES);
        assert!(capped.ends_with('\n'));
        assert!(capped.len() % block.len() == 0);
    }

    #[test]
    fn redirects_stay_on_the_api_origin() {
        assert_eq!(
            origin("https://api.bitbucket.org/2.0/x"),
            "https://api.bitbucket.org"
        );
        assert_eq!(origin("http://127.0.0.1:8080/a/b"), "http://127.0.0.1:8080");
        assert_eq!(
            origin("https://api.bitbucket.org"),
            "https://api.bitbucket.org"
        );
        assert_ne!(origin("https://evil.example/2.0/x"), origin(API_BASE));
    }

    #[test]
    fn forbidden_error_names_missing_scopes() {
        let body = json!({ "type": "error", "error": {
            "message": "Your credentials lack one or more required privilege scopes.",
            "detail": { "granted": ["pullrequest"], "required": ["account"] } } });
        assert_eq!(
            forbidden_error(&body.to_string()),
            "Bitbucket API token is missing a required scope: read:user:bitbucket"
        );
        assert_eq!(
            forbidden_error("not json"),
            "Bitbucket denied access; check the API token's scopes"
        );
    }

    /// One canned response: status, extra headers, body.
    type Canned = (u16, Vec<(&'static str, String)>, String);

    /// Serves `responses` in order on a local port and returns the raw requests
    /// (request line, headers and any body) it saw.
    fn serve(responses: Vec<Canned>) -> (BitbucketConfig, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let config = BitbucketConfig {
            email: "me@example.com".into(),
            token: "secret-token".into(),
            account_id: "acct-1".into(),
            api_base: format!("http://{}", listener.local_addr().unwrap()),
        };
        let base = config.api_base.clone();
        let handle = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for (status, headers, body) in responses {
                // Lets a canned `next` link point back at this server.
                let body = body.replace("{BASE}", &base);
                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            if std::time::Instant::now() >= deadline {
                                return requests;
                            }
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(error) => panic!("{error}"),
                    }
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut head = String::new();
                {
                    let mut reader = BufReader::new(&mut stream);
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                            break;
                        }
                        head.push_str(&line);
                    }
                    let length = head.lines().find_map(|line| {
                        let (name, value) = line.split_once(": ")?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.parse::<usize>().unwrap())
                    });
                    if let Some(length) = length {
                        let mut body = vec![0; length];
                        reader.read_exact(&mut body).unwrap();
                        head.push_str("\r\n");
                        head.push_str(&String::from_utf8(body).unwrap());
                    }
                }
                requests.push(head);
                let extra: String = headers
                    .iter()
                    .map(|(name, value)| format!("{name}: {value}\r\n"))
                    .collect();
                write!(
                    stream,
                    "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
            requests
        });
        (config, handle)
    }

    fn ok(body: Value) -> Canned {
        (200, Vec::new(), body.to_string())
    }

    #[test]
    fn pull_request_list_caps_page_size_and_scopes_the_query() {
        let (config, server) = serve(vec![ok(json!({ "values": [] }))]);

        let items =
            bitbucket_list_work_items_for(&config, "acme/app", "pr", true, "all", 100).unwrap();

        assert!(items.is_empty());
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 1);
        let head = &requests[0];
        let line = head.lines().next().unwrap();
        assert!(
            line.starts_with("GET /repositories/acme/app/pullrequests?"),
            "{line}"
        );
        assert!(line.contains("pagelen=50"), "{line}");
        assert!(!line.contains("pagelen=100"), "{line}");
        assert!(line.contains("state=OPEN&state=MERGED"), "{line}");
        assert!(
            line.contains("&fields=%2Bvalues.reviewers,%2Bvalues.participants&q="),
            "{line}"
        );
        assert!(
            line.contains(&format!(
                "q={}",
                encode_component(
                    "(reviewers.account_id=\"acct-1\" OR author.account_id=\"acct-1\")"
                )
            )),
            "{line}"
        );
        assert!(
            head.to_ascii_lowercase().contains("authorization: basic "),
            "{head}"
        );
    }

    #[test]
    fn open_list_omits_the_user_query_and_merged_states() {
        let (config, server) = serve(vec![ok(json!({ "values": [] }))]);

        bitbucket_list_work_items_for(&config, "acme/app", "pr", false, "open", 10).unwrap();

        let line = server.join().unwrap()[0]
            .lines()
            .next()
            .unwrap()
            .to_string();
        assert!(line.contains("pagelen=10"), "{line}");
        assert!(line.contains("state=OPEN"), "{line}");
        assert!(!line.contains("MERGED"), "{line}");
        assert!(!line.contains("q="), "{line}");
    }

    fn pr_rows(rows: &[(i64, &str)]) -> Canned {
        let rows: Vec<_> = rows
            .iter()
            .map(|(id, state)| {
                json!({ "id": id, "title": format!("PR {id}"), "state": state,
                    "source": { "repository": { "full_name": "Acme/app" } }, "links": { "html": {
                    "href": format!("https://bitbucket.org/acme/app/pull-requests/{id}") } } })
            })
            .collect();
        ok(json!({ "values": rows }))
    }

    #[test]
    fn branch_pull_request_is_the_open_one_or_else_the_newest() {
        for (rows, expected) in [
            (
                &[(9, "MERGED"), (8, "DECLINED"), (7, "OPEN")][..],
                Some((7, "open")),
            ),
            (&[(9, "MERGED"), (8, "DECLINED")], Some((9, "merged"))),
            (&[(9, "DECLINED"), (8, "MERGED")], Some((9, "closed"))),
            (&[(9, "SUPERSEDED")], Some((9, "closed"))),
            (&[], None),
        ] {
            let (config, server) = serve(vec![pr_rows(rows)]);
            let pr = branch_pr_for(&config, "acme/app", "topic", None).unwrap();
            server.join().unwrap();
            let found = pr.as_ref().map(|pr| (pr.number, pr.state.as_str()));
            assert_eq!(found, expected, "{rows:?}");
        }
    }

    #[test]
    fn branch_query_excludes_forks_and_escapes_the_branch_name() {
        let fork = json!({ "id": 9, "title": "Fork", "state": "OPEN",
            "source": { "repository": { "full_name": "acme/app-fork" } } });
        let (config, server) = serve(vec![ok(json!({ "values": [fork] }))]);

        let pr = branch_pr_for(&config, "acme/app", r#"fix/"a"\b&é"#, None).unwrap();
        assert_eq!(pr, None);

        let requests = server.join().unwrap();
        let target = requests[0].split(' ').nth(1).unwrap();
        let url = url::Url::parse(&format!("{}{target}", config.api_base)).unwrap();
        assert_eq!(url.path(), "/repositories/acme/app/pullrequests");
        let query = |name: &str| -> Vec<String> {
            url.query_pairs()
                .filter(|(key, _)| key == name)
                .map(|(_, value)| value.into())
                .collect()
        };
        assert_eq!(
            query("q"),
            [r#"source.branch.name="fix/\"a\"\\b&é" AND source.repository.full_name~"acme/app""#]
        );
        assert_eq!(query("sort"), ["-created_on"]);
        assert_eq!(query("state"), ["OPEN", "MERGED", "DECLINED", "SUPERSEDED"]);
    }

    /// A checkout on branch `topic` whose origin is on Bitbucket.
    fn bitbucket_checkout() -> tempfile::TempDir {
        let checkout = tempfile::tempdir().unwrap();
        for args in [
            &["init", "-q"][..],
            &["symbolic-ref", "HEAD", "refs/heads/topic"],
            &["remote", "add", "origin", "git@bitbucket.org:acme/app.git"],
        ] {
            let mut git = Command::new("git");
            assert!(git
                .args(args)
                .current_dir(checkout.path())
                .status()
                .unwrap()
                .success());
        }
        checkout
    }

    #[test]
    fn this_pr_in_a_bitbucket_checkout_links_its_pull_request() {
        let checkout = bitbucket_checkout();
        let app = tempfile::tempdir().unwrap();
        let (config, server) = serve(vec![pr_rows(&[(7, "OPEN")])]);
        write_config(app.path(), &config).unwrap();

        let item = crate::session_groups::resolve_work_item(
            "review this PR",
            checkout.path(),
            Some(app.path()),
            None,
        )
        .unwrap();

        assert_eq!(server.join().unwrap().len(), 1);
        assert_eq!((item.kind.as_str(), item.repo.as_str()), ("pr", "acme/app"));
        assert_eq!(item.url, "https://bitbucket.org/acme/app/pull-requests/7");
    }

    #[test]
    fn branch_status_is_empty_without_an_answer_from_bitbucket() {
        let checkout = bitbucket_checkout();
        let app = tempfile::tempdir().unwrap();
        let status = crate::scm::pr_status(checkout.path(), Some(app.path()), false);
        assert_eq!(status, Ok(None), "not connected");
        let status = || branch_pr(app.path(), "acme/app", "topic", false);
        for code in [400, 401, 403, 404, 429, 500] {
            let (config, server) = serve(vec![(code, Vec::new(), "{}".into())]);
            write_config(app.path(), &config).unwrap();
            assert_eq!(status(), None, "{code}");
            assert_eq!(server.join().unwrap().len(), 1);
        }
        // Nothing listens there any more.
        assert_eq!(status(), None, "unreachable");
    }

    #[test]
    fn polling_the_branch_status_reuses_a_recent_answer() {
        let app = tempfile::tempdir().unwrap();
        let number =
            |polled| branch_pr(app.path(), "acme/app", "topic", polled).map(|pr| pr.number);
        let (config, server) = serve(vec![
            (429, Vec::new(), "{}".into()),
            pr_rows(&[(7, "OPEN")]),
        ]);
        write_config(app.path(), &config).unwrap();
        assert_eq!((number(true), number(true)), (None, None));
        assert_eq!((number(false), number(true)), (Some(7), Some(7)));
        assert_eq!(server.join().unwrap().len(), 2);

        delete_config(app.path()).unwrap();
        assert_eq!(number(true), None, "disconnected");
    }

    fn create_topic_pr(checkout: &Path, app: Option<&Path>) -> Result<String, String> {
        crate::scm::pr_create(checkout, " Add x ", " Why \n", "main", "topic", app)
    }

    #[test]
    fn creating_a_pull_request_posts_it_and_the_phone_sees_it_at_once() {
        let checkout = bitbucket_checkout();
        let app = tempfile::tempdir().unwrap();
        let polled = || {
            crate::scm::pr_status(checkout.path(), Some(app.path()), true)
                .unwrap()
                .map(|pr| (pr.number, pr.state))
        };
        let url = "https://bitbucket.org/acme/app/pull-requests/7";
        let created = json!({ "id": 7, "title": "Add x", "state": "OPEN",
            "links": { "html": { "href": url } } });
        let (config, server) = serve(vec![
            pr_rows(&[]),
            // A merged pull request for the branch is no obstacle.
            pr_rows(&[(3, "MERGED")]),
            (201, Vec::new(), created.to_string()),
        ]);
        write_config(app.path(), &config).unwrap();
        assert_eq!(polled(), None);

        let result = create_topic_pr(checkout.path(), Some(app.path()));

        assert_eq!(result, Ok(url.to_string()));
        assert_eq!(polled(), Some((7, "open".into())));
        let requests = server.join().unwrap();
        assert!(requests[1].starts_with("GET "), "{}", requests[1]);
        let into_main = encode_component(" AND destination.branch.name=\"main\"");
        assert!(requests[1].contains(&into_main), "{}", requests[1]);
        let (head, body) = requests[2].split_once("\r\n\r\n").unwrap();
        assert!(
            head.starts_with("POST /repositories/acme/app/pullrequests HTTP/1.1\r\n"),
            "{head}"
        );
        assert_eq!(
            serde_json::from_str::<Value>(body).unwrap(),
            json!({
                "title": "Add x",
                "description": "Why",
                "source": { "branch": { "name": "topic" } },
                "destination": { "branch": { "name": "main" } },
            })
        );
    }

    #[test]
    fn a_pull_request_is_not_created_over_an_open_one_or_without_an_answer() {
        let checkout = bitbucket_checkout();
        let app = tempfile::tempdir().unwrap();
        for (response, expected) in [
            (
                pr_rows(&[(7, "OPEN")]),
                "A pull request for branch \"topic\" into branch \"main\" already exists:\n\
                 https://bitbucket.org/acme/app/pull-requests/7",
            ),
            (
                (401, Vec::new(), "{}".into()),
                "Bitbucket email or API token is invalid",
            ),
        ] {
            let (config, server) = serve(vec![response]);
            write_config(app.path(), &config).unwrap();
            let error = create_topic_pr(checkout.path(), Some(app.path())).unwrap_err();
            assert_eq!(error, expected);
            assert_eq!(server.join().unwrap().len(), 1);
        }
    }

    #[test]
    fn a_refused_pull_request_says_why_and_is_sent_once() {
        let checkout = bitbucket_checkout();
        let app = tempfile::tempdir().unwrap();
        let error = |error: Value| json!({ "type": "error", "error": error }).to_string();
        let redirect = |to: &str| (307, vec![("Location", to.to_string())], String::new());
        for (refusal, expected) in [
            (
                (
                    400,
                    vec![],
                    error(json!({ "message": "Bad request",
                        "fields": { "source": ["This field is required.", "Not found."] },
                        "detail": "You must specify a valid source branch." })),
                ),
                "Bad request\nYou must specify a valid source branch.\n\
                 source: This field is required.\nsource: Not found.",
            ),
            (
                (
                    400,
                    vec![],
                    error(json!({ "message": "source: branch not found: topic",
                        "fields": { "source": ["branch not found: topic"] } })),
                ),
                "source: branch not found: topic",
            ),
            (
                (403, vec![], error(json!({ "message": "Read-only." }))),
                "Bitbucket denied access: Read-only.",
            ),
            (
                (500, vec![], String::new()),
                "Bitbucket request failed (500)",
            ),
            (
                redirect("http://other.invalid/steal"),
                "Bitbucket request failed (307)",
            ),
            (
                redirect("/repositories/acme/new/pullrequests"),
                "Bitbucket request failed (307)",
            ),
        ] {
            let (config, server) = serve(vec![
                pr_rows(&[]),
                pr_rows(&[]),
                refusal,
                pr_rows(&[(7, "OPEN")]),
            ]);
            write_config(app.path(), &config).unwrap();
            assert_eq!(branch_pr(app.path(), "acme/app", "topic", false), None);
            let result = create_topic_pr(checkout.path(), Some(app.path()));
            assert_eq!(result.unwrap_err(), expected);
            // The cached "none" is dropped, in case it was created after all.
            assert!(branch_pr(app.path(), "acme/app", "topic", true).is_some());
            let requests = server.join().unwrap();
            let posts = requests.iter().filter(|r| r.starts_with("POST ")).count();
            assert_eq!((requests.len(), posts), (4, 1));
        }
    }

    #[test]
    fn creating_a_pull_request_without_a_connection_points_to_settings() {
        let checkout = bitbucket_checkout();
        let app = tempfile::tempdir().unwrap();
        for app in [Some(app.path()), None] {
            assert_eq!(
                create_topic_pr(checkout.path(), app).unwrap_err(),
                "Connect Bitbucket in Settings"
            );
        }
    }

    #[test]
    fn issue_kind_is_rejected_since_bitbucket_removed_issues() {
        let config = BitbucketConfig {
            email: "me@example.com".into(),
            token: "t".into(),
            account_id: "a".into(),
            api_base: "http://127.0.0.1:1".into(),
        };
        let error = bitbucket_list_work_items_for(&config, "acme/app", "issue", false, "open", 10)
            .unwrap_err();
        assert_eq!(error, "Unsupported Bitbucket task kind");
    }

    #[test]
    fn list_errors_name_the_repository() {
        let body = json!({ "type": "error", "error": { "message": "Invalid pagelen" } });
        let (config, server) = serve(vec![(400, Vec::new(), body.to_string())]);

        let error = bitbucket_list_work_items_for(&config, "acme/app", "pr", false, "open", 10)
            .unwrap_err();

        server.join().unwrap();
        assert_eq!(
            error,
            "Bitbucket pull requests for acme/app: Invalid pagelen"
        );
    }

    #[test]
    fn diff_follows_same_origin_redirects_and_keeps_credentials() {
        let redirect = |to: &str| (302, vec![("Location", to.to_string())], String::new());
        let stat = json!({ "values": [
            { "lines_added": 2, "lines_removed": 1, "new": { "path": "a.rs" } }
        ]});
        let (config, server) = serve(vec![
            redirect("/repositories/acme/app/diffstat/abc..def"),
            ok(stat),
            redirect("/repositories/acme/app/diff/abc..def"),
            (
                200,
                Vec::new(),
                "diff --git a/a.rs b/a.rs\n+x\n".to_string(),
            ),
        ]);

        let diff = bitbucket_pr_diff_for(&config, "acme/app", 7).unwrap();

        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 4);
        assert!(requests[1].starts_with("GET /repositories/acme/app/diffstat/abc..def"));
        assert!(requests[3].starts_with("GET /repositories/acme/app/diff/abc..def"));
        for head in &requests {
            assert!(
                head.to_ascii_lowercase().contains("authorization: basic "),
                "credentials dropped on a hop: {head}"
            );
        }
        assert_eq!((diff.additions, diff.deletions), (2, 1));
        assert_eq!(diff.files[0].path, "a.rs");
        assert!(diff.patch.starts_with("diff --git"));
    }

    #[test]
    fn redirects_to_another_origin_are_not_followed() {
        let (config, server) = serve(vec![(
            302,
            vec![("Location", "http://other.invalid/steal".to_string())],
            String::new(),
        )]);

        let error = bitbucket_get(&config, "/user").err().unwrap();

        assert_eq!(server.join().unwrap().len(), 1);
        assert_eq!(error, "Bitbucket request failed (302)");
    }

    #[test]
    fn maps_build_statuses_to_checks_keeping_the_newest_per_key() {
        let value = json!({ "values": [
            { "key": "pipeline", "name": "Pipeline - pullrequests: **", "state": "SUCCESSFUL",
              "url": "https://bitbucket.org/acme/app/pipelines/results/9",
              "created_on": "2026-10-07T22:40:00Z", "updated_on": "2026-10-07T22:48:29Z" },
            { "key": "sonar", "name": "", "state": "INPROGRESS",
              "created_on": "2026-10-07T22:41:00Z", "updated_on": "2026-10-07T22:42:00Z" },
            { "key": "pipeline", "name": "Pipeline - pullrequests: **", "state": "FAILED",
              "created_on": "2026-10-07T20:00:00Z", "updated_on": "2026-10-07T20:05:00Z" },
            { "key": "lint", "name": "Lint", "state": "STOPPED" },
            { "key": "odd", "name": "Odd", "state": "SOMETHING_NEW", "url": "" },
            { "key": "", "name": "" }
        ]});

        let checks = parse_pr_checks(&value).unwrap();

        let summary: Vec<_> = checks
            .checks
            .iter()
            .map(|c| (c.name.as_str(), c.state.as_str()))
            .collect();
        assert_eq!(
            summary,
            [
                ("Pipeline - pullrequests: **", "pass"),
                ("sonar", "pending"),
                ("Lint", "cancel"),
                ("Odd", "unknown"),
            ]
        );
        let pipeline = &checks.checks[0];
        assert_eq!(
            pipeline.url.as_deref(),
            Some("https://bitbucket.org/acme/app/pipelines/results/9")
        );
        assert_eq!(
            pipeline.completed_at.as_deref(),
            Some("2026-10-07T22:48:29Z")
        );
        // A running build has not completed, even though it has an update time.
        assert_eq!(checks.checks[1].completed_at, None);
        assert_eq!(checks.checks[3].url, None);
    }

    #[test]
    fn pr_checks_take_the_head_commit_from_the_statuses() {
        let (config, server) = serve(vec![ok(json!({ "values": [
            { "key": "ci", "name": "CI", "state": "FAILED", "commit": { "hash": "deadbeef" } }
        ]}))]);

        let checks = bitbucket_pr_checks_for(&config, "acme/app", 7).unwrap();

        let requests = server.join().unwrap();
        assert!(
            requests[0].starts_with(
                "GET /repositories/acme/app/pullrequests/7/statuses?pagelen=100&sort=-updated_on "
            ),
            "{}",
            requests[0]
        );
        assert_eq!(checks.head_oid, "deadbeef");
        assert_eq!(checks.checks[0].state, "fail");
    }

    const ITEM: &str = "/repositories/acme/app/pullrequests/7";

    fn pr_json(state: &str, draft: bool) -> Value {
        json!({ "id": 7, "title": "Add x", "state": state, "draft": draft })
    }
    fn refusal(status: u16, message: &str) -> Canned {
        let body = json!({ "type": "error", "error": { "message": message } });
        (status, vec![], body.to_string())
    }
    fn queued(location: &str) -> Canned {
        (202, vec![("Location", location.to_string())], String::new())
    }
    /// `serve` does not fill in {BASE} in headers, so this uses the relative form.
    fn task() -> String {
        format!("{ITEM}/merge/task-status/abc")
    }
    fn pending() -> Canned {
        ok(json!({ "task_status": "PENDING" }))
    }
    /// The request line without the HTTP version, and the JSON body.
    fn sent(request: &str) -> (String, Value) {
        let (head, body) = request.split_once("\r\n\r\n").unwrap_or((request, ""));
        let line = head.lines().next().unwrap();
        (
            line.trim_end_matches(" HTTP/1.1").to_string(),
            serde_json::from_str(body).unwrap_or_default(),
        )
    }

    #[test]
    fn a_merge_task_is_read_only_on_the_configured_api() {
        let (config, _server) = serve(vec![]);
        let config = BitbucketConfig {
            api_base: String::new(),
            ..config
        };
        for location in [
            "https://api.bitbucket.org/2.0/repositories/acme/app/t",
            "/2.0/repositories/acme/app/t",
        ] {
            assert_eq!(
                merge_task_path(&config, location).as_deref(),
                Some("/repositories/acme/app/t")
            );
        }
        for location in [
            "https://api.bitbucket.org.evil.invalid/2.0/t",
            "https://api.bitbucket.org/2.0.evil/t",
            "http://api.bitbucket.org/2.0/t",
            "",
        ] {
            assert_eq!(merge_task_path(&config, location), None, "{location}");
        }
    }

    /// Merges with three short polls and returns the state it ended in, plus
    /// every request.
    fn merge(answers: Vec<Canned>) -> (Result<String, String>, Vec<(String, Value)>) {
        let (config, server) = serve(answers);
        let polls = [Duration::from_millis(1); 3];
        let result = merge_pr(&config, "acme/app", 7, "squash", &polls).map(|pr| pr.state);
        let requests = server.join().unwrap();
        (
            result,
            requests.iter().map(|request| sent(request)).collect(),
        )
    }
    fn lines(requests: &[(String, Value)]) -> Vec<&str> {
        requests.iter().map(|(line, _)| line.as_str()).collect()
    }

    #[test]
    fn a_merge_sends_the_strategy_and_keeps_the_source_branch() {
        let (result, requests) = merge(vec![ok(pr_json("MERGED", false))]);

        assert_eq!(result, Ok("merged".into()));
        assert_eq!(
            requests,
            [(
                format!("POST {ITEM}/merge?async=true"),
                json!({ "type": "pullrequest", "merge_strategy": "squash",
                    "close_source_branch": false })
            )]
        );
    }

    #[test]
    fn a_queued_merge_is_followed_until_it_ends_and_sent_once() {
        let post = format!("POST {ITEM}/merge?async=true");
        let poll = format!("GET {}", task());
        let done =
            || ok(json!({ "task_status": "SUCCESS", "merge_result": pr_json("MERGED", false) }));
        for (ending, expected) in [
            (done(), Ok("merged".to_string())),
            (
                refusal(400, "Removed from the merge queue."),
                Err("Removed from the merge queue.".into()),
            ),
            // The documented error body, without relying on its status.
            (
                refusal(200, "A merge check failed."),
                Err("A merge check failed.".into()),
            ),
            (
                (409, vec![], String::new()),
                Err("A branch changed while Bitbucket was merging, so nothing was merged. Review the changes and try again.".into()),
            ),
        ] {
            let (result, requests) = merge(vec![queued(&task()), pending(), ending]);
            assert_eq!(result, expected);
            assert_eq!(lines(&requests), [&*post, &*poll, &*poll]);
        }
        // One unreadable poll says nothing about the merge.
        let (result, _) = merge(vec![queued(&task()), (502, vec![], String::new()), done()]);
        assert_eq!(result, Ok("merged".into()));
    }

    #[test]
    fn a_merge_without_a_known_end_is_neither_a_success_nor_a_failure() {
        let post = format!("POST {ITEM}/merge?async=true");
        let poll = format!("GET {}", task());
        let read = format!("GET {ITEM}");
        let open = || ok(pr_json("OPEN", false));
        let limit = || refusal(429, "Rate limit");
        for (answers, expected) in [
            // Still running after the last poll.
            (
                vec![queued(&task()), pending(), pending(), pending(), open()],
                vec![&post, &poll, &poll, &poll, &read],
            ),
            // No more requests than needed once the hourly limit is reached.
            (
                vec![queued(&task()), limit(), open()],
                vec![&post, &poll, &read],
            ),
            // A task elsewhere is not followed, so the token stays here.
            (
                vec![queued("http://other.invalid/task"), open()],
                vec![&post, &read],
            ),
            (
                vec![(202, vec![], String::new()), open()],
                vec![&post, &read],
            ),
            // Bitbucket timed out on its own merge, which may still land.
            (vec![refusal(555, "Timed out"), open()], vec![&post, &read]),
        ] {
            let (result, requests) = merge(answers);
            assert_eq!(result, Ok("open".into()));
            assert_eq!(lines(&requests), expected);
        }
        // Finished in the meantime.
        let (result, _) = merge(vec![
            refusal(555, "Timed out"),
            ok(pr_json("MERGED", false)),
        ]);
        assert_eq!(result, Ok("merged".into()));
        // Not even the pull request can be read.
        let (result, _) = merge(vec![queued(&task()), limit(), limit()]);
        let error = result.unwrap_err();
        assert!(error.contains("may still be running"), "{error}");
    }

    #[test]
    fn a_refused_merge_says_why_and_is_not_tried_again() {
        for (answer, expected) in [
            (
                refusal(400, "2 approvals are required."),
                "2 approvals are required.",
            ),
            (
                refusal(503, "The merge queue could not be checked."),
                "The merge queue could not be checked.",
            ),
            (
                refusal(429, "Rate limit"),
                "Bitbucket's hourly request limit is reached. It frees up within the hour.",
            ),
            (
                (
                    307,
                    vec![("Location", format!("{ITEM}/merge"))],
                    String::new(),
                ),
                "Bitbucket request failed (307)",
            ),
        ] {
            let (result, requests) = merge(vec![answer]);
            assert_eq!(result, Err(expected.to_string()));
            assert_eq!(requests.len(), 1);
        }
    }

    #[test]
    fn a_draft_change_sends_back_everything_else_as_it_was() {
        let whole = json!({
            "title": " Add x ", "description": "Why\n\nBecause ", "close_source_branch": true,
            "destination": { "branch": { "name": "release" } },
            "reviewers": [{ "uuid": "{ada}" }, { "uuid": "{bob}" }],
        });
        for draft in [true, false] {
            let (config, server) = serve(vec![ok(whole.clone()), ok(pr_json("OPEN", draft))]);
            let pr = set_draft(&config, "acme/app", 7, draft).unwrap();
            assert_eq!(pr.draft, draft);

            let requests = server.join().unwrap();
            let mut body = whole.clone();
            body["draft"] = draft.into();
            assert_eq!(sent(&requests[1]), (format!("PUT {ITEM}"), body));
        }
        // Without the reviewers there is nothing safe to send.
        let mut partial = whole.clone();
        partial.as_object_mut().unwrap().remove("reviewers");
        let (config, server) = serve(vec![ok(partial)]);
        let error = set_draft(&config, "acme/app", 7, true).unwrap_err();
        assert!(error.contains("it was not changed"), "{error}");
        assert_eq!(server.join().unwrap().len(), 1);
        // An ignored field is not reported as done.
        let (config, _server) = serve(vec![ok(whole), ok(pr_json("OPEN", false))]);
        assert!(set_draft(&config, "acme/app", 7, true).is_err());
    }

    #[test]
    fn merge_options_name_what_blocks_and_what_is_not_known() {
        let check = |kind: &str, blocking: bool, status: &str, more: Value| {
            let mut row = json!({ "type": kind, "status": status, "required": true,
                "blocking": blocking });
            let more = more.as_object().unwrap().clone();
            row.as_object_mut().unwrap().extend(more);
            row
        };
        let standard = |kind: &str| json!({ "check": { "kind": kind } });
        let branch = |default: &str| {
            ok(json!({ "destination": { "branch": {
                "merge_strategies": ["merge_commit", "squash", "octopus"],
                "default_merge_strategy": default } } }))
        };
        let checks = ok(json!({ "values": [
            check("pullrequest_state_check", false, "PASSED", json!({ "state": "OPEN" })),
            check("standard_merge_check", true, "FAILED", json!({
                "check": { "kind": "minimum_approvals" },
                "requirement": { "minimum_approvals": 2 }, "observed": { "approval_count": 1 } })),
            // Failed, but the repository does not enforce it.
            check("standard_merge_check", false, "FAILED", standard("failed_builds")),
            check("custom_pre_merge_check", true, "FAILED", json!({
                "check": { "name": "Code owners" }, "message": "Ada must approve.\n" })),
            check("future_check", true, "FAILED", json!({})),
            check("git_mergeability_check", false, "UNKNOWN", json!({})),
            check("pullrequest_state_check", true, "FAILED", json!({ "state": "DRAFT" })),
        ] }));
        let (config, server) = serve(vec![branch("squash"), checks]);

        let options = merge_options_for(&config, "acme/app", 7).unwrap();

        assert_eq!(options.strategies, ["merge_commit", "squash", "octopus"]);
        assert_eq!(options.default_strategy, "squash");
        assert_eq!(
            options.blockers,
            [
                "Approvals: 1 of 2.",
                "Code owners: Ada must approve.",
                "Not passed: future check.",
                "The pull request is a draft."
            ]
        );
        assert!(options.unfinished);
        assert_eq!(options.checks_error, None);
        let requests = server.join().unwrap();
        assert_eq!(
            sent(&requests[0]).0,
            format!(
                "GET {ITEM}?fields=destination.branch.merge_strategies,\
                 destination.branch.default_merge_strategy"
            )
        );
        assert_eq!(
            sent(&requests[1]).0,
            format!("GET {ITEM}/mergeability/checks")
        );

        // Failing to read the checks is not the same as having none that block.
        for (answer, expected) in [
            (refusal(500, "Try later."), "Try later."),
            (
                ok(json!({ "values": [{ "type": "git_mergeability_check" }] })),
                "Bitbucket returned a merge check without a result",
            ),
        ] {
            let (config, _server) = serve(vec![branch("gone"), answer]);
            let options = merge_options_for(&config, "acme/app", 7).unwrap();
            assert_eq!(options.checks_error.as_deref(), Some(expected));
            assert_eq!(options.default_strategy, "merge_commit");
        }
        let (config, _server) = serve(vec![ok(json!({ "destination": {} }))]);
        assert!(merge_options_for(&config, "acme/app", 7).is_err());
    }

    #[test]
    fn inbox_actions_reach_only_the_items_own_provider() {
        let app = tempfile::tempdir().unwrap();
        let service = crate::inbox::Service {
            data_dir: app.path().into(),
            cwd: app.path().into(),
        };
        let item = |provider: &str, number| crate::inbox::Item {
            provider: provider.into(),
            kind: "pr".into(),
            repo: "acme/app".into(),
            number,
            project_path: "/work/app".into(),
            ..Default::default()
        };
        // An invalid number ends the GitHub path before it runs `gh`.
        assert_eq!(
            service.action(&item("github", 0), "close").unwrap_err(),
            "GitHub pull request number must be positive"
        );
        for provider in ["gitlab", "azuredevops", "linear", "jira"] {
            let error = service.action(&item(provider, 7), "close").unwrap_err();
            assert!(error.contains("not available"), "{provider}: {error}");
        }

        let polled = || branch_pr(app.path(), "acme/app", "topic", true).map(|pr| pr.state);
        let (config, server) = serve(vec![
            pr_rows(&[(7, "OPEN")]),
            ok(pr_json("DECLINED", false)),
            pr_rows(&[(7, "DECLINED")]),
            refusal(400, "Already declined."),
        ]);
        write_config(app.path(), &config).unwrap();
        let bitbucket = item("bitbucket", 7);
        assert_eq!(polled().as_deref(), Some("open"));
        let declined = service.action(&bitbucket, "close").unwrap();
        assert_eq!(declined.status(), "Closed");
        assert_eq!(declined.key(), bitbucket.key());
        assert_eq!(declined.project_path, "/work/app");
        assert_eq!(polled().as_deref(), Some("closed"), "the phone sees it");
        assert_eq!(
            service.action(&bitbucket, "close").unwrap_err(),
            "Already declined."
        );
        // None of these is a merge, so nothing is sent.
        for action in ["reopen", "merge", "merge:", ""] {
            assert!(service.action(&bitbucket, action).is_err(), "{action}");
        }
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 4);
        assert_eq!(
            sent(&requests[1]),
            (format!("POST {ITEM}/decline"), json!({}))
        );
    }

    /// Everything the native Inbox asks for on one 30-second refresh of a pull
    /// request with the Builds tab open and one running build expanded.
    #[test]
    fn a_refresh_reads_three_requests_plus_one_per_running_build() {
        let steps = || ok(json!({ "values": [] }));
        let (config, server) = serve(vec![
            ok(json!({ "id": 7, "source": { "branch": { "name": "topic" } } })),
            ok(json!({ "values": [] })),
            ok(
                json!({ "values": [{ "key": "ci", "name": "CI", "state": "INPROGRESS",
                "url": "https://bitbucket.org/acme/app/pipelines/results/42" }] }),
            ),
            steps(),
            // Spare answers, so that extra requests are counted.
            steps(),
            steps(),
        ]);
        let directory = tempfile::tempdir().unwrap();
        write_config(directory.path(), &config).unwrap();
        let service = crate::inbox::Service {
            data_dir: directory.path().into(),
            cwd: directory.path().into(),
        };
        let item = crate::inbox::Item {
            provider: "bitbucket".into(),
            kind: "pr".into(),
            repo: "acme/app".into(),
            number: 7,
            ..Default::default()
        };

        assert_eq!(service.details(&item).unwrap().head_ref_name, "topic");
        service.thread(&item).unwrap();
        let checks = service.checks(&item).unwrap();
        let build = build_id(checks.checks[0].url.as_deref().unwrap(), &item.repo).unwrap();
        bitbucket_build_details(service.data_dir.clone(), item.repo.clone(), build).unwrap();

        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 3 + 1, "{requests:#?}");
    }

    #[test]
    fn list_follows_pagination_up_to_the_requested_limit() {
        let page = |ids: &[i64], next: bool| {
            let values: Vec<Value> = ids
                .iter()
                .map(|id| {
                    json!({ "id": id, "title": "t", "state": "OPEN",
                            "author": { "display_name": "A" } })
                })
                .collect();
            let mut body = json!({ "values": values });
            if next {
                body["next"] = json!("{BASE}/repositories/acme/app/pullrequests?page=2");
            }
            ok(body)
        };
        let (config, server) = serve(vec![page(&[1, 2], true), page(&[3, 4], true)]);

        let items =
            bitbucket_list_work_items_for(&config, "acme/app", "pr", false, "all", 3).unwrap();

        assert_eq!(items.len(), 3);
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].contains("pagelen=3"), "{}", requests[0]);
        assert!(requests[1].starts_with("GET /repositories/acme/app/pullrequests?page=2"));
    }

    #[test]
    fn the_final_page_cannot_exceed_the_limit() {
        let rows = |n: usize| json!({ "values": vec![json!({}); n] });
        let (config, server) = serve(vec![ok(rows(4))]);
        let (values, truncated) = bitbucket_get_values(&config, "/x", 3).unwrap();
        server.join().unwrap();
        assert_eq!((values.len(), truncated), (3, true));

        let (config, server) = serve(vec![ok(rows(3))]);
        let (values, truncated) = bitbucket_get_values(&config, "/x", 3).unwrap();
        server.join().unwrap();
        assert_eq!((values.len(), truncated), (3, false));
    }

    #[test]
    fn empty_pages_that_link_to_themselves_stop() {
        let looping = || ok(json!({ "values": [], "next": "{BASE}/x" }));
        let (config, server) = serve((0..MAX_PAGES).map(|_| looping()).collect());

        let error = bitbucket_get_values(&config, "/x", 100).unwrap_err();

        server.join().unwrap();
        assert_eq!(error, "Bitbucket returned too many pages");
    }

    #[test]
    fn pagination_links_to_another_origin_are_not_followed() {
        let (config, server) = serve(vec![ok(json!({
            "values": [{}],
            "next": "http://other.invalid/page2"
        }))]);

        let error = bitbucket_get_values(&config, "/x", 100).unwrap_err();

        assert_eq!(server.join().unwrap().len(), 1);
        assert_eq!(error, "Bitbucket returned an unexpected pagination link");
    }

    #[test]
    fn pr_checks_gather_every_status_page_without_mixing_commits() {
        let row = |key: &str, commit: &str| json!({ "key": key, "name": key, "state": "SUCCESSFUL", "commit": { "hash": commit } });
        let (config, server) = serve(vec![
            ok(json!({
                "values": [row("a", "new")],
                "next": "{BASE}/repositories/acme/app/pullrequests/7/statuses?page=2"
            })),
            ok(json!({ "values": [row("b", "new"), row("c", "old")] })),
        ]);

        let checks = bitbucket_pr_checks_for(&config, "acme/app", 7).unwrap();

        assert_eq!(server.join().unwrap().len(), 2);
        assert_eq!(checks.head_oid, "new");
        let names: Vec<_> = checks.checks.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["a", "b"]);
    }

    #[test]
    fn diff_text_rejects_a_redirect_it_cannot_follow() {
        let (config, server) = serve(vec![(
            302,
            vec![("Location", "http://other.invalid/steal".to_string())],
            String::new(),
        )]);

        let error = bitbucket_get_text(&config, "/x/diff").unwrap_err();

        assert_eq!(server.join().unwrap().len(), 1);
        assert_eq!(error, "Bitbucket request failed (302)");
    }

    #[test]
    fn pr_checks_reject_a_malformed_status_payload() {
        let error = parse_pr_checks(&json!({ "oops": [] })).unwrap_err();
        assert_eq!(error, "Bitbucket did not return build statuses");
    }

    #[test]
    fn maps_pipeline_steps_to_check_states() {
        let value = json!({ "values": [
            { "name": "Build", "state": { "name": "COMPLETED", "result": { "name": "SUCCESSFUL" } },
              "started_on": "2026-10-07T10:00:00Z", "completed_on": "2026-10-07T10:02:00Z" },
            { "name": "Test", "state": { "name": "COMPLETED", "result": { "name": "FAILED" } } },
            { "name": "Lint", "state": { "name": "COMPLETED", "result": { "name": "ERROR" } } },
            { "name": "Deploy", "state": { "name": "COMPLETED", "result": { "name": "STOPPED" } } },
            { "name": "Docs", "state": { "name": "COMPLETED", "result": { "name": "NOT_RUN" } } },
            { "name": "Smoke", "state": { "name": "IN_PROGRESS" } },
            { "name": "Queue", "state": { "name": "PENDING" } },
            { "name": "Mystery", "state": { "name": "SOMETHING" } },
            { "name": "", "state": { "name": "COMPLETED", "result": { "name": "SUCCESSFUL" } } },
            { "state": { "name": "COMPLETED", "result": { "name": "FAILED" } } }
        ]});

        let details = parse_build_steps(&value).unwrap();

        let states: Vec<_> = details
            .steps
            .iter()
            .map(|s| (s.name.as_str(), s.state.as_str()))
            .collect();
        assert_eq!(
            states,
            [
                ("Build", "pass"),
                ("Test", "fail"),
                ("Lint", "fail"),
                ("Deploy", "cancel"),
                ("Docs", "skipping"),
                ("Smoke", "pending"),
                ("Queue", "pending"),
                ("Mystery", "unknown"),
                ("Step 9", "pass"),
                ("Step 10", "fail"),
            ]
        );
        assert_eq!(
            details.steps[0].completed_at.as_deref(),
            Some("2026-10-07T10:02:00Z")
        );
        assert_eq!(details.notice, None);
        assert!(details.annotations.is_empty());
    }

    #[test]
    fn build_details_read_every_page_of_steps_by_build_number() {
        let step = json!({ "name": "Build", "state": { "name": "COMPLETED", "result": { "name": "SUCCESSFUL" } } });
        let (config, server) = serve(vec![
            ok(json!({
                "values": [step],
                "next": "{BASE}/repositories/acme/app/pipelines/42/steps/?page=2"
            })),
            ok(json!({ "values": [step] })),
        ]);

        let details = bitbucket_build_details_for(&config, "acme/app", "42").unwrap();

        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(
            requests[0].starts_with("GET /repositories/acme/app/pipelines/42/steps/?pagelen=100 "),
            "{}",
            requests[0]
        );
        assert_eq!(details.steps.len(), 2);
        assert_eq!(details.notice, None);
    }

    #[test]
    fn build_details_fall_back_to_the_uuid_when_the_number_is_not_addressable() {
        let missing = || (404, Vec::new(), "{}".to_string());
        let (config, server) = serve(vec![
            missing(),
            missing(),
            ok(json!({ "values": [
                { "build_number": 43, "uuid": "{other}" },
                { "build_number": 42, "uuid": "{abc-123}" }
            ]})),
            ok(json!({ "values": [] })),
        ]);

        let details = bitbucket_build_details_for(&config, "acme/app", "42").unwrap();

        let requests = server.join().unwrap();
        assert!(requests[1].starts_with("GET /repositories/acme/app/pipelines/42 "));
        assert!(requests[2].contains("/pipelines/?sort=-created_on&pagelen=100"));
        assert!(requests[3].contains("/pipelines/%7Babc-123%7D/steps/"));
        assert!(details.steps.is_empty());
        assert_eq!(details.notice, None);
    }

    #[test]
    fn build_details_do_not_look_further_when_the_request_is_refused() {
        for (status, expected) in [
            (401, "Bitbucket email or API token is invalid"),
            (
                429,
                "Bitbucket's hourly request limit is reached. It frees up within the hour.",
            ),
            (500, "boom"),
        ] {
            let refused = || {
                let body = json!({ "error": { "message": "boom" } });
                (status, Vec::new(), body.to_string())
            };
            let (config, server) = serve(vec![refused()]);
            let error = bitbucket_build_details_for(&config, "acme/app", "42").unwrap_err();
            assert_eq!(server.join().unwrap().len(), 1);
            assert_eq!(error, expected);

            // Nor does the lookup itself go on to list pipelines.
            let (config, server) = serve(vec![(404, Vec::new(), "{}".into()), refused()]);
            let error = bitbucket_build_details_for(&config, "acme/app", "42").unwrap_err();
            assert_eq!(server.join().unwrap().len(), 2);
            assert_eq!(error, expected);
        }
    }

    #[test]
    fn build_details_say_what_scope_is_missing_instead_of_failing() {
        let body = json!({ "type": "error", "error": {
            "message": "Your credentials lack one or more required privilege scopes.",
            "detail": { "granted": ["pullrequest"], "required": ["pipeline"] } } });
        let (config, server) = serve(vec![(403, Vec::new(), body.to_string())]);

        let details = bitbucket_build_details_for(&config, "acme/app", "42").unwrap();

        server.join().unwrap();
        assert!(details.steps.is_empty());
        let notice = details.notice.unwrap();
        assert!(notice.contains("read:pipeline:bitbucket"), "{notice}");
        assert!(notice.contains("Settings"), "{notice}");
        // A token's scopes are fixed at creation, so "add it" would mislead.
        assert!(notice.contains("create a new token"), "{notice}");
        assert!(!notice.contains("Add it"), "{notice}");
    }

    #[test]
    fn build_details_report_a_missing_pipeline_without_erroring() {
        let (config, server) = serve(vec![
            (404, Vec::new(), "{}".to_string()),
            (404, Vec::new(), "{}".to_string()),
            ok(json!({ "values": [ { "build_number": 7, "uuid": "{x}" } ] })),
        ]);

        let details = bitbucket_build_details_for(&config, "acme/app", "42").unwrap();

        server.join().unwrap();
        assert_eq!(
            details.notice.as_deref(),
            Some("Bitbucket has no steps for this build.")
        );
    }

    #[test]
    fn build_details_reject_a_bad_build_number() {
        let config = BitbucketConfig {
            email: "e".into(),
            token: "t".into(),
            account_id: "a".into(),
            api_base: "http://127.0.0.1:1".into(),
        };
        for bad in ["", "0", "-3", "abc", "1; DROP"] {
            assert_eq!(
                bitbucket_build_details_for(&config, "acme/app", bad).unwrap_err(),
                "Invalid Bitbucket build number",
                "{bad:?}"
            );
        }
    }
}
