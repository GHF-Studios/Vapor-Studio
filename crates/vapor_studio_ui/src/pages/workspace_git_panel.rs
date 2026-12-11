use super::super::StudioApp;
use super::super::components::design::{StatusTone, status_text};
use eframe::egui;

impl StudioApp {
    pub(super) fn draw_workspace_git_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Repositories and Git changes");
        ui.label(
            "Vapor reads local changes and cached branches. Refreshing does not contact a remote.",
        );

        let Some(snapshot) = self
            .service
            .as_ref()
            .map(|service| service.latest_snapshot().clone())
        else {
            status_text(
                ui,
                "Vapor is unavailable. Reconnect to inspect repositories.",
                StatusTone::Caution,
            );
            return;
        };
        let branch_actions_enabled = snapshot
            .available_actions
            .iter()
            .find(|action| action.id == "workspace.create-local-branch")
            .is_some_and(|action| action.enabled);
        let branch_action_reason = snapshot
            .available_actions
            .iter()
            .find(|action| action.id == "workspace.create-local-branch")
            .and_then(|action| action.reason.clone());
        let continue_task_merge_enabled = snapshot
            .available_actions
            .iter()
            .find(|action| action.id == "workspace.continue-branch-task-merge")
            .is_some_and(|action| action.enabled || action.queueable);
        let abort_task_merge_enabled = snapshot
            .available_actions
            .iter()
            .find(|action| action.id == "workspace.abort-branch-task-merge")
            .is_some_and(|action| action.enabled || action.queueable);
        let preview_push_enabled = snapshot
            .available_actions
            .iter()
            .find(|action| action.id == "workspace.preview-branch-push")
            .is_some_and(|action| action.enabled || action.queueable);
        let confirm_push_enabled = snapshot
            .available_actions
            .iter()
            .find(|action| action.id == "workspace.confirm-branch-push")
            .is_some_and(|action| action.enabled || action.queueable);
        let diff_actions_enabled = snapshot
            .available_actions
            .iter()
            .find(|action| action.id == "workspace.inspect-git-diff")
            .is_some_and(|action| action.enabled);
        let refresh_enabled = snapshot
            .available_actions
            .iter()
            .find(|action| action.id == "workspace.refresh-superworkspace-git-state")
            .is_some_and(|action| action.enabled);
        let superworkspace = snapshot.superworkspace;
        if superworkspace.status != "ready" {
            status_text(
                ui,
                superworkspace
                    .error
                    .as_deref()
                    .unwrap_or("The Vapor source workspace is not initialized."),
                StatusTone::Caution,
            );
            return;
        }

        ui.weak(superworkspace.root.as_deref().unwrap_or("Vapor sources"));
        let mut requested_action = None;
        if ui
            .add_enabled(
                refresh_enabled,
                egui::Button::new("Refresh local Git state"),
            )
            .clicked()
        {
            requested_action = Some(vapor_client_protocol::ClientAction::Workspace(
                vapor_client_protocol::WorkspaceAction::RefreshSuperworkspaceGitState,
            ));
        }
        for repository in &superworkspace.repositories {
            let mut selected_paths = self
                .git_selected_paths
                .get(&repository.name)
                .cloned()
                .unwrap_or_default();
            let all_changed_paths = &repository.local_changes.paths;
            selected_paths.retain(|id| all_changed_paths.iter().any(|path| &path.id == id));
            ui.push_id(&repository.root, |ui| {
                ui.collapsing(&repository.name, |ui| {
                    ui.weak(format!("{} · {}", repository.kind, repository.root));
                    if let Some(error) = repository.git_error.as_deref() {
                        status_text(ui, error, StatusTone::Caution);
                    }
                    match repository.current_branch.as_deref() {
                        Some(branch) => ui.label(format!("Current: {}", safe_branch_label(branch))),
                        None => ui.label("Current: detached HEAD"),
                    };
                    let changes = &repository.local_changes;
                    if let Some(error) = changes.error.as_deref() {
                        status_text(ui, error, StatusTone::Caution);
                    } else if changes.staged.is_empty()
                        && changes.unstaged.is_empty()
                        && changes.untracked.is_empty()
                        && changes.conflicted.is_empty()
                    {
                        ui.weak("Working tree clean");
                    } else {
                        for (label, paths) in [
                            ("Staged", &changes.staged),
                            ("Unstaged", &changes.unstaged),
                            ("Untracked", &changes.untracked),
                            ("Conflicts", &changes.conflicted),
                        ] {
                            if !paths.is_empty() {
                                ui.label(format!("{label} ({}):", paths.len()));
                                for path in paths {
                                    ui.weak(format!("  {}", safe_branch_label(path)));
                                }
                            }
                        }
                    }
                    if let Some(error) = changes.conflict_inspection_error.as_deref() {
                        status_text(ui, error, StatusTone::Caution);
                    }
                    for conflict in &changes.conflict_details {
                        ui.collapsing(
                            format!("Resolve conflict: {}", safe_branch_label(&conflict.path)),
                            |ui| {
                                draw_conflict_side(ui, "Base", conflict.base.as_ref());
                                draw_conflict_side(ui, "Ours", conflict.ours.as_ref());
                                draw_conflict_side(ui, "Theirs", conflict.theirs.as_ref());
                                ui.horizontal(|ui| {
                                    if ui
                                        .add_enabled(
                                            branch_actions_enabled,
                                            egui::Button::new("Use ours and stage"),
                                        )
                                        .clicked()
                                    {
                                        requested_action = Some(
                                            vapor_client_protocol::ClientAction::Workspace(
                                                vapor_client_protocol::WorkspaceAction::ResolveGitMergeConflict {
                                                    repository_name: repository.name.clone(),
                                                    path: conflict.path.clone(),
                                                    choice: vapor_client_protocol::GitConflictChoice::Ours,
                                                },
                                            ),
                                        );
                                    }
                                    if ui
                                        .add_enabled(
                                            branch_actions_enabled,
                                            egui::Button::new("Use theirs and stage"),
                                        )
                                        .clicked()
                                    {
                                        requested_action = Some(
                                            vapor_client_protocol::ClientAction::Workspace(
                                                vapor_client_protocol::WorkspaceAction::ResolveGitMergeConflict {
                                                    repository_name: repository.name.clone(),
                                                    path: conflict.path.clone(),
                                                    choice: vapor_client_protocol::GitConflictChoice::Theirs,
                                                },
                                            ),
                                        );
                                    }
                                });
                            },
                        );
                    }
                    if let Some(task_merge) = &changes.branch_task_merge {
                        ui.separator();
                        ui.label(format!(
                            "This conflict merge belongs to task '{}' (branch '{}').",
                            safe_branch_label(&task_merge.task_id),
                            safe_branch_label(&task_merge.branch),
                        ));
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(
                                    continue_task_merge_enabled
                                        && changes.conflicted.is_empty(),
                                    egui::Button::new("Complete task merge"),
                                )
                                .clicked()
                            {
                                requested_action = Some(
                                    vapor_client_protocol::ClientAction::Workspace(
                                        vapor_client_protocol::WorkspaceAction::ContinueBranchTaskMerge {
                                            task_id: task_merge.task_id.clone(),
                                            repository_name: repository.name.clone(),
                                        },
                                    ),
                                );
                            }
                            if ui
                                .add_enabled(
                                    abort_task_merge_enabled,
                                    egui::Button::new("Abort task merge"),
                                )
                                .clicked()
                            {
                                requested_action = Some(
                                    vapor_client_protocol::ClientAction::Workspace(
                                        vapor_client_protocol::WorkspaceAction::AbortBranchTaskMerge {
                                            task_id: task_merge.task_id.clone(),
                                            repository_name: repository.name.clone(),
                                        },
                                    ),
                                );
                            }
                        });
                    }
                    if !all_changed_paths.is_empty() {
                        ui.label("Select paths to stage, unstage, commit, or review:");
                        for path in all_changed_paths {
                            let mut selected = selected_paths.contains(&path.id);
                            if ui
                                .add_enabled(
                                    path.selectable,
                                    egui::Checkbox::new(&mut selected, safe_branch_label(&path.display)),
                                )
                                .changed()
                            {
                                if selected {
                                    selected_paths.insert(path.id.clone());
                                } else {
                                    selected_paths.remove(&path.id);
                                }
                            }
                            if !path.selectable {
                                ui.weak("This filename is not valid UTF-8 and cannot be selected by the current Git action interface.");
                            }
                        }
                        let selected = selected_paths
                            .iter()
                            .filter_map(|id| all_changed_paths.iter().find(|path| &path.id == id))
                            .flat_map(|path| path.pathspecs.iter().cloned())
                            .collect::<std::collections::BTreeSet<_>>()
                            .into_iter()
                            .collect::<Vec<_>>();
                        let any_selected = !selected.is_empty();
                        let selected_all_staged = any_selected
                            && selected_paths.iter().all(|id| {
                                all_changed_paths
                                    .iter()
                                    .find(|path| &path.id == id)
                                    .is_some_and(|path| {
                                        path.staged
                                            && !path.unstaged
                                            && !path.untracked
                                            && !path.conflicted
                                            && path.selectable
                                    })
                            });
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(
                                    diff_actions_enabled && any_selected,
                                    egui::Button::new("Review selected staged"),
                                )
                                .clicked()
                            {
                                requested_action = Some(vapor_client_protocol::ClientAction::Workspace(
                                    vapor_client_protocol::WorkspaceAction::InspectGitDiff {
                                        repository_name: repository.name.clone(),
                                        staged: true,
                                        paths: selected.clone(),
                                    },
                                ));
                            }
                            if ui
                                .add_enabled(
                                    diff_actions_enabled && any_selected,
                                    egui::Button::new("Review selected unstaged"),
                                )
                                .clicked()
                            {
                                requested_action = Some(vapor_client_protocol::ClientAction::Workspace(
                                    vapor_client_protocol::WorkspaceAction::InspectGitDiff {
                                        repository_name: repository.name.clone(),
                                        staged: false,
                                        paths: selected.clone(),
                                    },
                                ));
                            }
                            if ui
                                .add_enabled(
                                    diff_actions_enabled && any_selected,
                                    egui::Button::new("Stage selected"),
                                )
                                .clicked()
                            {
                                requested_action = Some(vapor_client_protocol::ClientAction::Workspace(
                                    vapor_client_protocol::WorkspaceAction::StageGitPaths {
                                        repository_name: repository.name.clone(),
                                        paths: selected.clone(),
                                    },
                                ));
                            }
                            if ui
                                .add_enabled(
                                    diff_actions_enabled && any_selected,
                                    egui::Button::new("Unstage selected"),
                                )
                                .clicked()
                            {
                                requested_action = Some(vapor_client_protocol::ClientAction::Workspace(
                                    vapor_client_protocol::WorkspaceAction::UnstageGitPaths {
                                        repository_name: repository.name.clone(),
                                        paths: selected.clone(),
                                    },
                                ));
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.label("Commit message");
                            ui.text_edit_singleline(&mut self.git_commit_message);
                            if ui
                                .add_enabled(
                                    diff_actions_enabled
                                        && selected_all_staged
                                        && !self.git_commit_message.trim().is_empty(),
                                    egui::Button::new("Commit selected"),
                                )
                                .clicked()
                            {
                                requested_action = Some(vapor_client_protocol::ClientAction::Workspace(
                                    vapor_client_protocol::WorkspaceAction::CommitGitPaths {
                                        repository_name: repository.name.clone(),
                                        message: self.git_commit_message.clone(),
                                        paths: selected,
                                    },
                                ));
                            }
                        });
                    }
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(diff_actions_enabled, egui::Button::new("View staged diff"))
                            .clicked()
                        {
                            requested_action = Some(vapor_client_protocol::ClientAction::Workspace(
                                vapor_client_protocol::WorkspaceAction::InspectGitDiff {
                                    repository_name: repository.name.clone(),
                                    staged: true,
                                    paths: Vec::new(),
                                },
                            ));
                        }
                        if ui
                            .add_enabled(
                                diff_actions_enabled,
                                egui::Button::new("View unstaged diff"),
                            )
                            .clicked()
                        {
                            requested_action = Some(vapor_client_protocol::ClientAction::Workspace(
                                vapor_client_protocol::WorkspaceAction::InspectGitDiff {
                                    repository_name: repository.name.clone(),
                                    staged: false,
                                    paths: Vec::new(),
                                },
                            ));
                        }
                    });
                    if let Some(preview) = superworkspace
                        .git_diff_preview
                        .as_ref()
                        .filter(|preview| preview.repository_name == repository.name)
                    {
                        let selected_now = selected_paths
                            .iter()
                            .filter_map(|id| all_changed_paths.iter().find(|path| &path.id == id))
                            .flat_map(|path| path.pathspecs.iter().cloned())
                            .collect::<std::collections::BTreeSet<_>>()
                            .into_iter()
                            .collect::<Vec<_>>();
                        let stale = !preview.paths.is_empty() && preview.paths != selected_now;
                        ui.label(if preview.staged { "Staged diff" } else { "Unstaged diff" });
                        if preview.paths.is_empty() {
                            ui.weak("Preview scope: all paths");
                        } else {
                            let labels = preview
                                .paths
                                .iter()
                                .map(|path| safe_branch_label(path))
                                .collect::<Vec<_>>()
                                .join(", ");
                            ui.weak(format!("Preview paths: {labels}"));
                        }
                        if stale {
                            status_text(
                                ui,
                                "Selection changed; this diff is a previous preview. Review the current selection again.",
                                StatusTone::Caution,
                            );
                        }
                        if preview.truncated {
                            status_text(
                                ui,
                                "Preview is truncated at 256 KiB.",
                                StatusTone::Caution,
                            );
                        }
                        if stale {
                            // Keep the old preview metadata visible, but never
                            // present its patch as current for a different selection.
                        } else if preview.patch.is_empty() {
                            ui.weak("No patch for this selection. Untracked files are listed above but are not read into previews.");
                        } else {
                            egui::ScrollArea::vertical()
                                .max_height(280.0)
                                .show(ui, |ui| {
                                    ui.label(egui::RichText::new(&preview.patch).monospace());
                                });
                        }
                    }
                    ui.horizontal(|ui| {
                        ui.label("New branch");
                        ui.text_edit_singleline(&mut self.git_branch_draft);
                        if ui
                            .add_enabled(branch_actions_enabled, egui::Button::new("Create locally"))
                            .clicked()
                        {
                            requested_action = Some(vapor_client_protocol::ClientAction::Workspace(
                                vapor_client_protocol::WorkspaceAction::CreateLocalBranch {
                                    repository_name: repository.name.clone(),
                                    branch: self.git_branch_draft.trim().to_owned(),
                                    from: None,
                                },
                            ));
                        }
                    });
                    ui.label("Local branches");
                    if repository.local_branches.is_empty() {
                        ui.weak("None");
                    } else {
                        for branch in &repository.local_branches {
                            ui.horizontal(|ui| {
                                ui.label(safe_branch_label(branch));
                                if repository.current_branch.as_deref() != Some(branch.as_str())
                                    && ui
                                        .add_enabled(branch_actions_enabled, egui::Button::new("Switch"))
                                        .clicked()
                                {
                                    requested_action = Some(
                                        vapor_client_protocol::ClientAction::Workspace(
                                            vapor_client_protocol::WorkspaceAction::CheckoutLocalBranch {
                                                repository_name: repository.name.clone(),
                                                branch: branch.clone(),
                                            },
                                        ),
                                    );
                                }
                            });
                        }
                    }
                    ui.label("Cached remote-tracking branches");
                    if repository.remote_tracking_branches.is_empty() {
                        ui.weak("None");
                    } else {
                        for branch in &repository.remote_tracking_branches {
                            ui.label(format!("  {}", safe_branch_label(branch)));
                        }
                    }
                    ui.separator();
                    ui.label("Push branch");
                    let remote_draft = self
                        .git_push_remote_drafts
                        .entry(repository.name.clone())
                        .or_insert_with(|| "origin".to_owned());
                    let destination_draft = self
                        .git_push_destination_drafts
                        .entry(repository.name.clone())
                        .or_insert_with(|| repository.current_branch.clone().unwrap_or_default());
                    ui.horizontal(|ui| {
                        ui.label("Remote");
                        ui.text_edit_singleline(remote_draft);
                        ui.label("Destination branch");
                        ui.text_edit_singleline(destination_draft);
                        if ui
                            .add_enabled(
                                preview_push_enabled
                                    && repository.current_branch.is_some()
                                    && !remote_draft.trim().is_empty()
                                    && !destination_draft.trim().is_empty(),
                                egui::Button::new("Preview push"),
                            )
                            .clicked()
                        {
                            requested_action = Some(vapor_client_protocol::ClientAction::Workspace(
                                vapor_client_protocol::WorkspaceAction::PreviewBranchPush {
                                    repository_name: repository.name.clone(),
                                    remote: remote_draft.trim().to_owned(),
                                    destination_branch: destination_draft.trim().to_owned(),
                                },
                            ));
                        }
                    });
                    if let Some(preview) = superworkspace
                        .git_push_preview
                        .as_ref()
                        .filter(|preview| preview.repository_name == repository.name)
                    {
                        let same_request = preview.remote == remote_draft.trim()
                            && preview.destination_branch == destination_draft.trim()
                            && repository.current_branch.as_deref()
                                == Some(preview.source_branch.as_str());
                        ui.label(format!(
                            "{} → {}:{}",
                            safe_branch_label(&preview.source_branch),
                            safe_branch_label(&preview.remote),
                            safe_branch_label(&preview.destination_branch),
                        ));
                        ui.weak(format!("Source commit: {}", short_commit(&preview.source_commit)));
                        match preview.remote_commit.as_deref() {
                            Some(commit) => ui.weak(format!("Observed remote commit: {}", short_commit(commit))),
                            None => ui.weak("Destination branch does not exist on the remote yet."),
                        };
                        if preview.commits_to_send.is_empty() {
                            ui.weak("No commits to send.");
                        } else {
                            ui.label(format!("Commits to send ({}):", preview.commits_to_send.len()));
                            for commit in &preview.commits_to_send {
                                ui.weak(format!("  {}", safe_branch_label(commit)));
                            }
                        }
                        if preview.has_local_changes {
                            status_text(
                                ui,
                                "The source working tree has uncommitted changes; they are not included in this push.",
                                StatusTone::Caution,
                            );
                        }
                        if !same_request {
                            status_text(
                                ui,
                                "This preview no longer matches the selected branch, remote, or destination. Preview again before confirming.",
                                StatusTone::Caution,
                            );
                        }
                        if ui
                            .add_enabled(
                                confirm_push_enabled && same_request,
                                egui::Button::new("Confirm and push these commits"),
                            )
                            .clicked()
                        {
                            requested_action = Some(vapor_client_protocol::ClientAction::Workspace(
                                vapor_client_protocol::WorkspaceAction::ConfirmBranchPush {
                                    repository_name: repository.name.clone(),
                                    remote: preview.remote.clone(),
                                    destination_branch: preview.destination_branch.clone(),
                                    confirmation_token: preview.confirmation_token.clone(),
                                },
                            ));
                        }
                    }
                });
            });
            self.git_selected_paths
                .insert(repository.name.clone(), selected_paths);
        }
        if !self.git_action_status.is_empty() {
            ui.label(&self.git_action_status);
        }
        if !branch_actions_enabled && let Some(reason) = branch_action_reason {
            ui.weak(reason);
        }
        if let Some(action) = requested_action {
            let status = match &action {
                vapor_client_protocol::ClientAction::Workspace(
                    vapor_client_protocol::WorkspaceAction::InspectGitDiff { staged, .. },
                ) => Some(if *staged {
                    "Staged diff loaded."
                } else {
                    "Unstaged diff loaded."
                }),
                vapor_client_protocol::ClientAction::Workspace(
                    vapor_client_protocol::WorkspaceAction::StageGitPaths { .. },
                ) => Some("Selected paths staged."),
                vapor_client_protocol::ClientAction::Workspace(
                    vapor_client_protocol::WorkspaceAction::UnstageGitPaths { .. },
                ) => Some("Selected paths unstaged; worktree files were kept."),
                vapor_client_protocol::ClientAction::Workspace(
                    vapor_client_protocol::WorkspaceAction::CommitGitPaths { .. },
                ) => Some("Selected paths committed."),
                vapor_client_protocol::ClientAction::Workspace(
                    vapor_client_protocol::WorkspaceAction::PreviewBranchPush { .. },
                ) => Some("Push preview requested. The remote is being checked."),
                vapor_client_protocol::ClientAction::Workspace(
                    vapor_client_protocol::WorkspaceAction::ConfirmBranchPush { .. },
                ) => Some("Push confirmed. Vapor is sending the reviewed commits."),
                vapor_client_protocol::ClientAction::Workspace(
                    vapor_client_protocol::WorkspaceAction::ResolveGitMergeConflict {
                        choice, ..
                    },
                ) => Some(match choice {
                    vapor_client_protocol::GitConflictChoice::Ours => {
                        "Selected ours and staged that conflict path."
                    }
                    vapor_client_protocol::GitConflictChoice::Theirs => {
                        "Selected theirs and staged that conflict path."
                    }
                }),
                _ => None,
            };
            self.git_action_status = match self.apply_service_action(action) {
                Ok(()) => status.unwrap_or("Git workspace refreshed.").to_owned(),
                Err(error) => error,
            };
        }
    }
}

fn draw_conflict_side(
    ui: &mut egui::Ui,
    label: &str,
    side: Option<&vapor_client_protocol::GitConflictSideSnapshot>,
) {
    ui.label(egui::RichText::new(label).strong());
    let Some(side) = side else {
        ui.weak("Deleted on this side.");
        return;
    };
    match side.kind {
        vapor_client_protocol::GitConflictSideKindSnapshot::SubmoduleCommit => {
            ui.weak(format!(
                "Submodule commit {}",
                side.object_id.as_deref().unwrap_or("unknown")
            ));
        }
        vapor_client_protocol::GitConflictSideKindSnapshot::Blob if side.binary => {
            ui.weak(format!("Binary blob ({} bytes).", side.byte_len));
        }
        vapor_client_protocol::GitConflictSideKindSnapshot::Blob if side.too_large => {
            ui.weak(format!(
                "Large blob ({} bytes); preview omitted.",
                side.byte_len
            ));
        }
        vapor_client_protocol::GitConflictSideKindSnapshot::Blob => {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(side.text.as_deref().unwrap_or_default()).monospace(),
                )
                .wrap(),
            );
        }
    }
}

fn short_commit(commit: &str) -> &str {
    commit.get(..commit.len().min(12)).unwrap_or(commit)
}

fn safe_branch_label(branch: &str) -> String {
    let mut output = String::new();
    for character in branch.chars() {
        let code = character as u32;
        let invisible_or_directional = matches!(
            code,
            0x00ad | 0x061c | 0x180e | 0x200b..=0x200f | 0x202a..=0x202e
                | 0x2060..=0x2064 | 0x2066..=0x206f | 0xfeff
        );
        if character.is_control() || invisible_or_directional {
            output.push_str(&format!("\\u{{{code:04x}}}"));
        } else {
            output.push(character);
        }
    }
    output
}
