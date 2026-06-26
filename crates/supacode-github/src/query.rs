//! The batched GraphQL query builder (spec §3.7).

use std::collections::HashMap;

/// Escape a branch name for embedding in a GraphQL string literal.
pub fn escape_graphql_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(c),
        }
    }
    out
}

/// Build the aliased batch query plus the `alias → branch` map.
///
/// One `branch{index}` aliased `pullRequests(...)` selection per branch. The
/// `mergeQueueEntry` selection is omitted when `include_merge_queue_entry` is
/// false (GHES < 3.8 fallback).
pub fn make_batch_pull_requests_query(
    branches: &[String],
    include_merge_queue_entry: bool,
) -> (String, HashMap<String, String>) {
    let mut alias_map = HashMap::new();
    let mut selections = String::new();

    for (index, branch) in branches.iter().enumerate() {
        let alias = format!("branch{index}");
        alias_map.insert(alias.clone(), branch.clone());
        let escaped = escape_graphql_string(branch);
        let merge_queue = if include_merge_queue_entry {
            " mergeQueueEntry { position estimatedTimeToMerge state }"
        } else {
            ""
        };
        selections.push_str(&format!(
            "{alias}: pullRequests(first: 5, states: [OPEN, MERGED], headRefName: \"{escaped}\", \
             orderBy: {{field: UPDATED_AT, direction: DESC}}) {{ nodes {{ number title state \
             additions deletions isDraft reviewDecision mergeable mergeStateStatus url updatedAt \
             headRefName baseRefName commits {{ totalCount }} author {{ login }}{merge_queue} \
             headRepository {{ name owner {{ login }} }} statusCheckRollup {{ contexts(first: 100) \
             {{ nodes {{ ... on CheckRun {{ name status conclusion startedAt completedAt detailsUrl }} \
             ... on StatusContext {{ context state targetUrl createdAt }} }} }} }} }} }} "
        ));
    }

    let query = format!(
        "query($owner: String!, $repo: String!) {{ repository(owner: $owner, name: $repo) {{ \
         {selections}}} }}"
    );
    (query, alias_map)
}
