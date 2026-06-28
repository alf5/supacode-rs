//! Left sidebar: a toolbar plus one section per repository, each listing its
//! worktrees. Repositories are diffed by id with `<For>`; the per-repo worktree
//! list is rebuilt reactively from the snapshot so presence/diff-stat changes
//! show up without recreating unrelated rows.

use crate::app::{create_worktree, select_worktree, AppState};
use crate::icons::Icon;
use crate::model::{RepoVm, WorktreeVm};
use crate::tauri::invoke_no_args;
use leptos::prelude::*;
use wasm_bindgen_futures::spawn_local;

#[component]
pub fn Sidebar() -> impl IntoView {
    let state = expect_context::<AppState>();

    let refresh = move |_| {
        spawn_local(async move {
            let _ = invoke_no_args::<()>("repos_refresh").await;
        });
        state.refresh();
    };

    view! {
        <aside class="sidebar">
            <div class="sidebar-toolbar">
                <span class="grow"></span>
                <button title="New worktree" on:click=move |_| create_worktree(state)>
                    <Icon name="plus" />
                </button>
                <button title="Refresh" on:click=refresh>
                    <Icon name="refresh" />
                </button>
            </div>
            <div class="sidebar-scroll">
                {move || {
                    let repos = state.repos.get();
                    if repos.is_empty() {
                        view! {
                            <div class="sidebar-empty">
                                <div class="big">
                                    <Icon name="folder" size=34 />
                                </div>
                                <div>"No repositories yet"</div>
                                <div class="sub">
                                    "Use \u{201c}Add repo\u{201d} in the title bar to get started."
                                </div>
                            </div>
                        }
                            .into_any()
                    } else {
                        view! {
                            <For
                                each=move || state.repos.get()
                                key=|r| r.id.clone()
                                children=move |r| repo_section(state, r)
                            />
                        }
                            .into_any()
                    }
                }}
            </div>
        </aside>
    }
}

fn repo_section(state: AppState, repo: RepoVm) -> AnyView {
    let repo_id = repo.id.clone();
    let initials = if repo.initials.is_empty() {
        repo.name.chars().take(2).collect::<String>().to_uppercase()
    } else {
        repo.initials.clone()
    };
    let chip_style = repo
        .color
        .clone()
        .map(|c| format!("background:{c}"))
        .unwrap_or_default();
    let name = repo.name.clone();

    // Reactive view of this repo's worktrees, recomputed from the snapshot.
    let wts = Memo::new(move |_| {
        state
            .repos
            .get()
            .into_iter()
            .find(|r| r.id == repo_id)
            .map(|r| r.worktrees)
            .unwrap_or_default()
    });

    view! {
        <div class="repo-section">
            <div class="repo-header">
                <span class="repo-initials" style=chip_style>
                    {initials}
                </span>
                <span class="repo-name">{name}</span>
            </div>
            {move || {
                wts.get()
                    .into_iter()
                    .map(|w| worktree_row(state, w))
                    .collect::<Vec<_>>()
            }}
        </div>
    }
    .into_any()
}

fn worktree_row(state: AppState, w: WorktreeVm) -> AnyView {
    let dot_class = match w.presence.as_str() {
        "working" => "wt-dot running",
        "awaiting_input" => "wt-dot awaiting",
        _ => "wt-dot",
    };
    let label = w.branch.clone().unwrap_or_else(|| w.name.clone());

    let agent_badge = w.agent.as_ref().and_then(|a| a.chars().next()).map(|c| {
        let initial = c.to_uppercase().to_string();
        view! { <span class="agent-badge">{initial}</span> }
    });

    let pin = w
        .is_pinned
        .then(|| view! { <span class="pin"><Icon name="pin" size=12 /></span> });

    let diffstat = match (w.added_lines, w.removed_lines) {
        (None, None) => None,
        (a, b) => {
            let added = a.unwrap_or(0);
            let removed = b.unwrap_or(0);
            Some(view! {
                <span class="diffstat">
                    <span class="add">{format!("+{added}")}</span>
                    " "
                    <span class="del">{format!("-{removed}")}</span>
                </span>
            })
        }
    };

    let id_for_class = w.id.clone();
    let row_class = move || {
        if state.selection.get().as_deref() == Some(id_for_class.as_str()) {
            "wt-row selected"
        } else {
            "wt-row"
        }
    };
    let id_for_click = w.id.clone();

    view! {
        <div class=row_class on:click=move |_| select_worktree(state, id_for_click.clone())>
            <span class=dot_class></span>
            <span class="wt-name">{label}</span>
            <span class="wt-badges">{agent_badge} {pin} {diffstat}</span>
        </div>
    }
    .into_any()
}
