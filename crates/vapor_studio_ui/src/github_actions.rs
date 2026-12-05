use super::StudioApp;
use eframe::egui;
use std::{
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::Duration,
};
use vapor_client_application::{
    ActionsRunner, ActionsRunnerStatus, GitHubActionsBridge, GitHubAuthorizationProgress,
    GitHubAuthorizationStatus, GitHubRunner,
};

#[derive(Default)]
pub(super) struct GitHubActionsState {
    status_text: String,
    verification: Option<(String, String)>,
    authorization: Option<GitHubAuthorizationStatus>,
    runners: Vec<GitHubRunner>,
    runner_status: Option<ActionsRunnerStatus>,
    receiver: Option<Receiver<BridgeEvent>>,
    busy: bool,
}

enum BridgeEvent {
    Started {
        url: String,
        code: String,
    },
    Waiting,
    Authorized,
    Status {
        authorization: GitHubAuthorizationStatus,
        runners: Vec<GitHubRunner>,
        runner: ActionsRunnerStatus,
    },
    LocalStatus(ActionsRunnerStatus),
    RemoteStatusUnavailable {
        error: String,
        authorization: Option<GitHubAuthorizationStatus>,
    },
    RunnerLifecycle(ActionsRunnerStatus),
    Forgotten,
    Error(String),
}

impl StudioApp {
    pub(super) fn draw_github_actions(&mut self, ui: &mut egui::Ui) {
        self.collect_github_actions_events();
        ui.heading("GitHub Actions runner bridge");
        ui.label("GitHub Actions dispatches work to Vapor. Vapor owns source checkout, tools, builds, tests, and persistent Cargo output.");
        ui.label("Install the pinned runner into Vapor User Data, then enable it as a per-user background task. Removing it unregisters this host and deletes only its isolated runner files.");

        let status_label = match self.github_actions.authorization {
            Some(GitHubAuthorizationStatus::NotAuthorized) => "Not authorized",
            Some(GitHubAuthorizationStatus::Authorized) => "Authorized",
            Some(GitHubAuthorizationStatus::Expired) => "Authorization expired",
            None => "Status not checked",
        };
        ui.horizontal(|ui| {
            ui.strong("Authorization:");
            ui.label(status_label);
        });
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !self.github_actions.busy,
                    egui::Button::new("Authorize with GitHub"),
                )
                .clicked()
            {
                self.start_github_authorization();
            }
            if ui
                .add_enabled(
                    !self.github_actions.busy,
                    egui::Button::new("Refresh status"),
                )
                .clicked()
            {
                self.start_github_status();
            }
            if ui
                .add_enabled(
                    !self.github_actions.busy,
                    egui::Button::new("Forget local authorization"),
                )
                .clicked()
            {
                self.start_github_forget();
            }
        });

        if let Some((url, code)) = &self.github_actions.verification {
            ui.separator();
            ui.hyperlink_to("Open GitHub device authorization", url);
            ui.monospace(format!("One-time code: {code}"));
            ui.label("Confirm the code in GitHub. Vapor will save only its rotating refresh token in protected Vapor User Data.");
        }

        if !self.github_actions.runners.is_empty() {
            ui.separator();
            ui.heading("Repository runners");
            for runner in &self.github_actions.runners {
                ui.label(format!(
                    "{} · {} · {}{}",
                    runner.name,
                    runner.status,
                    runner.id,
                    if runner.busy { " · busy" } else { "" }
                ));
            }
        }
        if let Some(runner) = &self.github_actions.runner_status {
            ui.separator();
            ui.heading("This device");
            ui.label(format!("Local lifecycle: {:?}", runner.lifecycle));
            ui.label(format!("Payload: {}", runner.installation_root.display()));
            for diagnostic in &runner.diagnostics {
                ui.label(format!("Local status detail: {diagnostic}"));
            }
            if let Some(status) = &runner.github_status {
                ui.label(format!("GitHub state: {status}{}", if runner.busy { " · busy" } else { "" }));
            }
        }
        ui.horizontal(|ui| {
            if ui.add_enabled(!self.github_actions.busy, egui::Button::new("Install runner")).clicked() {
                self.start_runner_install();
            }
            if ui.add_enabled(!self.github_actions.busy, egui::Button::new("Enable / start")).clicked() {
                self.start_runner_enable();
            }
            if ui.add_enabled(!self.github_actions.busy, egui::Button::new("Disable / stop")).clicked() {
                self.start_runner_disable();
            }
            if ui.add_enabled(!self.github_actions.busy, egui::Button::new("Remove runner")).clicked() {
                self.start_runner_remove();
            }
        });
        if !self.github_actions.status_text.is_empty() {
            ui.separator();
            ui.label(&self.github_actions.status_text);
        }
    }

    fn start_github_authorization(&mut self) {
        self.start_github_actions_job(|bridge, sender| {
            let mut flow = bridge
                .begin_authorization()
                .map_err(|error| error.to_string())?;
            let _ = sender.send(BridgeEvent::Started {
                url: flow.verification_uri.clone(),
                code: flow.user_code.clone(),
            });
            loop {
                match bridge
                    .advance_authorization(&mut flow)
                    .map_err(|error| error.to_string())?
                {
                    GitHubAuthorizationProgress::Waiting { poll_after } => {
                        let _ = sender.send(BridgeEvent::Waiting);
                        thread::sleep(poll_after.max(Duration::from_secs(1)));
                    }
                    GitHubAuthorizationProgress::Authorized => {
                        let _ = sender.send(BridgeEvent::Authorized);
                        break;
                    }
                    GitHubAuthorizationProgress::Denied => {
                        return Err("GitHub authorization was denied.".to_owned());
                    }
                    GitHubAuthorizationProgress::Expired => {
                        return Err(
                            "GitHub device code expired; start authorization again.".to_owned()
                        );
                    }
                }
            }
            Ok(())
        });
    }

    fn start_github_status(&mut self) {
        self.start_github_actions_job(|bridge, sender| {
            let mut runner = ActionsRunner::discover()?.local_status()?;
            let _ = sender.send(BridgeEvent::LocalStatus(runner.clone()));
            let authorization = match bridge.authorization_status() {
                Ok(authorization) => authorization,
                Err(error) => {
                    let _ = sender.send(BridgeEvent::RemoteStatusUnavailable { error: error.to_string(), authorization: None });
                    return Ok(());
                }
            };
            let runners = if authorization == GitHubAuthorizationStatus::Authorized {
                match bridge.runners() {
                    Ok(runners) => runners,
                    Err(error) => {
                        let _ = sender.send(BridgeEvent::RemoteStatusUnavailable { error: error.to_string(), authorization: Some(authorization) });
                        return Ok(());
                    }
                }
            } else {
                Vec::new()
            };
            if let Some(local_id) = runner.runner_id {
                if let Some(remote) = runners.iter().find(|remote| remote.id == local_id) {
                    runner.github_status = Some(remote.status.to_ascii_lowercase());
                    runner.busy = remote.busy;
                }
            }
            let _ = sender.send(BridgeEvent::Status {
                authorization,
                runners,
                runner,
            });
            Ok(())
        });
    }

    fn start_runner_install(&mut self) {
        self.start_github_actions_job(|_, sender| {
            let path = ActionsRunner::discover()?.install()?;
            let status = ActionsRunner::discover()?.status(&GitHubActionsBridge::discover().map_err(|error| error.to_string())?)?;
            let _ = (path, sender.send(BridgeEvent::RunnerLifecycle(status)));
            Ok(())
        });
    }

    fn start_runner_enable(&mut self) {
        self.start_github_actions_job(|bridge, sender| {
            let status = ActionsRunner::discover()?.enable(bridge)?;
            let _ = sender.send(BridgeEvent::RunnerLifecycle(status));
            Ok(())
        });
    }

    fn start_runner_disable(&mut self) {
        self.start_github_actions_job(|_, sender| {
            let status = ActionsRunner::discover()?.disable()?;
            let _ = sender.send(BridgeEvent::RunnerLifecycle(status));
            Ok(())
        });
    }

    fn start_runner_remove(&mut self) {
        self.start_github_actions_job(|bridge, sender| {
            let runner = ActionsRunner::discover()?;
            runner.remove(bridge)?;
            let status = runner.status(bridge)?;
            let _ = sender.send(BridgeEvent::RunnerLifecycle(status));
            Ok(())
        });
    }

    fn start_github_forget(&mut self) {
        self.start_github_actions_job(|bridge, sender| {
            bridge
                .clear_local_authorization()
                .map_err(|error| error.to_string())?;
            let _ = sender.send(BridgeEvent::Forgotten);
            Ok(())
        });
    }

    fn start_github_actions_job(
        &mut self,
        job: impl FnOnce(&GitHubActionsBridge, &mpsc::Sender<BridgeEvent>) -> Result<(), String>
        + Send
        + 'static,
    ) {
        self.github_actions.busy = true;
        self.github_actions.status_text = "Working…".to_owned();
        self.github_actions.verification = None;
        let (sender, receiver) = mpsc::channel();
        self.github_actions.receiver = Some(receiver);
        thread::spawn(move || {
            let result = GitHubActionsBridge::discover()
                .map_err(|error| error.to_string())
                .and_then(|bridge| job(&bridge, &sender));
            if let Err(error) = result {
                let _ = sender.send(BridgeEvent::Error(error));
            }
        });
    }

    fn collect_github_actions_events(&mut self) {
        let Some(receiver) = self.github_actions.receiver.as_ref() else {
            return;
        };
        let mut finished = false;
        loop {
            match receiver.try_recv() {
                Ok(BridgeEvent::Started { url, code }) => {
                    self.github_actions.verification = Some((url, code));
                    self.github_actions.status_text = "Waiting for approval in GitHub…".to_owned();
                }
                Ok(BridgeEvent::Waiting) => {
                    self.github_actions.status_text =
                        "GitHub authorization is still pending…".to_owned();
                }
                Ok(BridgeEvent::LocalStatus(runner)) => {
                    self.github_actions.authorization = None;
                    self.github_actions.runners.clear();
                    self.github_actions.runner_status = Some(runner);
                    self.github_actions.status_text =
                        "Local runner status refreshed; checking GitHub…".to_owned();
                }
                Ok(BridgeEvent::RemoteStatusUnavailable { error, authorization }) => {
                    apply_remote_authorization(&mut self.github_actions.authorization, authorization);
                    self.github_actions.runners.clear();
                    self.github_actions.status_text =
                        format!("Local runner status is available; GitHub status is unavailable: {error}");
                    self.github_actions.busy = false;
                    finished = true;
                }
                Ok(BridgeEvent::Authorized) => {
                    self.github_actions.authorization = Some(GitHubAuthorizationStatus::Authorized);
                    self.github_actions.status_text =
                        "GitHub authorization saved in Vapor User Data.".to_owned();
                    self.github_actions.busy = false;
                    finished = true;
                }
                Ok(BridgeEvent::Status {
                    authorization,
                    runners,
                    runner,
                }) => {
                    self.github_actions.authorization = Some(authorization);
                    self.github_actions.runners = runners;
                    self.github_actions.runner_status = Some(runner);
                    self.github_actions.status_text = if authorization == GitHubAuthorizationStatus::Authorized {
                        "Local and GitHub runner status refreshed.".to_owned()
                    } else {
                        "Local runner status refreshed; GitHub authorization is not active.".to_owned()
                    };
                    self.github_actions.busy = false;
                    finished = true;
                }
                Ok(BridgeEvent::RunnerLifecycle(runner)) => {
                    self.github_actions.runner_status = Some(runner);
                    self.github_actions.status_text = "Local runner lifecycle updated.".to_owned();
                    self.github_actions.busy = false;
                    finished = true;
                }
                Ok(BridgeEvent::Forgotten) => {
                    self.github_actions.authorization =
                        Some(GitHubAuthorizationStatus::NotAuthorized);
                    self.github_actions.runners.clear();
                    self.github_actions.status_text = "Local GitHub authorization removed. This does not revoke the App installation or registered runners.".to_owned();
                    self.github_actions.busy = false;
                    finished = true;
                }
                Ok(BridgeEvent::Error(error)) => {
                    self.github_actions.status_text = error;
                    self.github_actions.busy = false;
                    finished = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.github_actions.busy = false;
                    finished = true;
                    break;
                }
            }
        }
        if finished {
            self.github_actions.receiver = None;
        }
    }
}

fn apply_remote_authorization(
    current: &mut Option<GitHubAuthorizationStatus>,
    observed: Option<GitHubAuthorizationStatus>,
) {
    if observed.is_some() {
        *current = observed;
    }
}

#[cfg(test)]
mod tests {
    use super::apply_remote_authorization;
    use vapor_client_application::GitHubAuthorizationStatus;

    #[test]
    fn runner_list_failure_preserves_known_authorization() {
        let mut current = Some(GitHubAuthorizationStatus::Authorized);
        apply_remote_authorization(&mut current, None);
        assert_eq!(current, Some(GitHubAuthorizationStatus::Authorized));

        apply_remote_authorization(&mut current, Some(GitHubAuthorizationStatus::Expired));
        assert_eq!(current, Some(GitHubAuthorizationStatus::Expired));
    }
}
