//! Branch → best-matching PR selection (spec §3.8).

use std::cmp::Ordering;
use std::collections::HashMap;

use crate::models::{GithubGraphQLPullRequestResponse, GithubPullRequest, PullRequestNode};

/// Map each queried branch to its best-matching PR.
///
/// The GraphQL query asks `headRefName == branch`, but fork PRs also surface
/// when the branch is the PR's *target*. Tiered candidate selection (spec §3.8):
/// upstream → fork → deleted-fork. Within the first non-empty tier, pick the max
/// by (state rank, newer `updatedAt`, higher number).
pub fn pull_requests_by_branch(
    alias_map: &HashMap<String, String>,
    response: &GithubGraphQLPullRequestResponse,
    owner: &str,
    repo: &str,
) -> HashMap<String, GithubPullRequest> {
    let mut result = HashMap::new();
    let repo_map = match response.repository() {
        Some(map) => map,
        None => return result,
    };
    let owner_lower = owner.to_lowercase();
    let repo_lower = repo.to_lowercase();

    for (alias, branch) in alias_map {
        let connection = match repo_map.get(alias) {
            Some(c) => c,
            None => continue,
        };
        let nodes = &connection.nodes;
        let branch_lower = branch.to_lowercase();

        // Tier 1: upstream — head-repo owner & name match the queried repo.
        let tier1: Vec<&PullRequestNode> = nodes
            .iter()
            .filter(|n| n.matches(&owner_lower, &repo_lower))
            .collect();

        // Tier 2: fork — has a head repo, and a base ref that isn't this branch.
        let tier2: Vec<&PullRequestNode> = nodes
            .iter()
            .filter(|n| {
                n.head_repository.is_some()
                    && n.base_ref_name
                        .as_ref()
                        .map(|b| b.to_lowercase() != branch_lower)
                        .unwrap_or(false)
            })
            .collect();

        let candidates: Vec<&PullRequestNode> = if !tier1.is_empty() {
            tier1
        } else if !tier2.is_empty() {
            tier2
        } else {
            // Tier 3: deleted fork — no head repo, base ref present and != branch.
            nodes
                .iter()
                .filter(|n| {
                    n.head_repository.is_none()
                        && n.base_ref_name
                            .as_ref()
                            .map(|b| b.to_lowercase() != branch_lower)
                            .unwrap_or(false)
                })
                .collect()
        };

        if let Some(best) = pick_best(&candidates) {
            result.insert(branch.clone(), best.pull_request());
        }
    }

    result
}

/// Pick the best node: higher state rank, then newer `updatedAt` (nil = oldest),
/// then higher number.
fn pick_best<'a>(candidates: &[&'a PullRequestNode]) -> Option<&'a PullRequestNode> {
    candidates.iter().copied().max_by(|a, b| {
        a.state_rank()
            .cmp(&b.state_rank())
            .then_with(|| cmp_updated(a, b))
            .then_with(|| a.number.cmp(&b.number))
    })
}

fn cmp_updated(a: &PullRequestNode, b: &PullRequestNode) -> Ordering {
    // `None` sorts as the distant past (Option<DateTime> already orders None < Some).
    a.updated_at.cmp(&b.updated_at)
}
