use super::StudioApp;
use eframe::egui;
use std::{
    ffi::OsString,
    process::Command,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::Duration,
};
use vapor_client_application::{
    AuthorizationProgress, PlatformAccess, SshAccessRequest, SshCommandResult, SshRequestStatus,
};

#[derive(Default)]
pub(super) struct PlatformAccessState {
    purpose: String,
    duration_hours: u8,
    deploy: bool,
    service_control: bool,
    host_admin: bool,
    request_id: String,
    fingerprint: String,
    command: String,
    arguments: String,
    status_text: String,
    verification: Option<(String, String)>,
    statuses: Vec<SshRequestStatus>,
    stdout: String,
    stderr: String,
    receiver: Option<Receiver<AccessEvent>>,
    busy: bool,
}

enum AccessEvent {
    RequestStarted { url: String, code: String },
    Waiting,
    Statuses(Vec<SshRequestStatus>),
    Output(SshCommandResult),
    Connected(String),
    Fingerprint(String),
    Complete(String),
    Error(String),
}

impl StudioApp {
    pub(super) fn draw_platform_access(&mut self, ui: &mut egui::Ui) {
        self.collect_platform_access_events();
        page_header(
            ui,
            "Platform access",
            "Request temporary SSH access",
            "Identity confirms your request, then a Platform operator reviews the grant. Vapor keeps the request proof, key, and host pin under Vapor User Data.",
        );
        ui.add_space(10.0);
        ui.heading("Request access");
        ui.label("Only request the capabilities needed for the task. Host administration must be requested by itself.");
        ui.horizontal(|ui| {
            ui.label("Purpose");
            ui.text_edit_singleline(&mut self.platform_access.purpose);
        });
        ui.horizontal(|ui| {
            ui.label("Duration (hours)");
            ui.add(egui::DragValue::new(&mut self.platform_access.duration_hours).range(1..=8));
        });
        ui.checkbox(
            &mut self.platform_access.deploy,
            "Deploy approved Vapor services",
        );
        ui.checkbox(
            &mut self.platform_access.service_control,
            "Inspect/control approved services",
        );
        ui.checkbox(
            &mut self.platform_access.host_admin,
            "Host administration (separate operator confirmation)",
        );
        let valid_capabilities = self.platform_access.host_admin
            != (self.platform_access.deploy || self.platform_access.service_control);
        if ui
            .add_enabled(
                !self.platform_access.busy && valid_capabilities,
                egui::Button::new("Request SSH access"),
            )
            .clicked()
        {
            self.start_platform_request();
        }
        if let Some((url, code)) = &self.platform_access.verification {
            ui.separator();
            ui.hyperlink_to("Open Identity confirmation", url);
            ui.monospace(format!("Confirmation code: {code}"));
            ui.label("After Identity approves, an operator still has to approve the SSH grant.");
        }

        ui.separator();
        ui.horizontal(|ui| {
            ui.heading("Your requests");
            if ui
                .add_enabled(
                    !self.platform_access.busy,
                    egui::Button::new("Refresh status"),
                )
                .clicked()
            {
                self.start_access_job(AccessJob::Refresh);
            }
            ui.add_enabled_ui(!self.platform_access.busy, |ui| {
                ui.label("Request ID");
                ui.text_edit_singleline(&mut self.platform_access.request_id);
            });
        });
        for status in self.platform_access.statuses.clone() {
            ui.group(|ui| {
                ui.horizontal(|ui| {
                    ui.strong(&status.id);
                    ui.label(&status.status);
                    if let Some(expires) = status.expires_at_unix {
                        ui.label(format!("expires {expires}"));
                    }
                });
                ui.label(format!(
                    "{}:{} · {} · {}",
                    status.host,
                    status.port,
                    status.username.as_deref().unwrap_or("awaiting approval"),
                    status.fingerprint
                ));
                if let Some(detail) = &status.detail {
                    ui.label(detail);
                }
                if status.status == "active" {
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                !self.platform_access.busy,
                                egui::Button::new("Connect in terminal"),
                            )
                            .clicked()
                        {
                            self.platform_access.request_id = status.id.clone();
                            self.start_access_job(AccessJob::Connect(status.id.clone()));
                        }
                        if ui
                            .add_enabled(
                                !self.platform_access.busy,
                                egui::Button::new("Review HTTPS-published host key"),
                            )
                            .clicked()
                        {
                            self.platform_access.fingerprint = String::new();
                            self.start_access_job(AccessJob::Metadata);
                        }
                    });
                }
            });
        }
        if !self.platform_access.fingerprint.is_empty() {
            ui.horizontal(|ui| {
                ui.label("HTTPS host-key fingerprint");
                ui.monospace(&self.platform_access.fingerprint);
                if ui
                    .add_enabled(
                        !self.platform_access.busy,
                        egui::Button::new("Confirm and pin"),
                    )
                    .clicked()
                {
                    self.start_access_job(AccessJob::Trust(
                        self.platform_access.fingerprint.clone(),
                    ));
                }
            });
        }

        ui.separator();
        ui.heading("Remote command");
        ui.label("One argument per line. Each argument is passed as one quoted shell word; no local shell parses it.");
        ui.horizontal(|ui| {
            ui.label("Executable");
            ui.text_edit_singleline(&mut self.platform_access.command);
        });
        ui.label("Arguments");
        ui.add(egui::TextEdit::multiline(&mut self.platform_access.arguments).desired_rows(3));
        if ui
            .add_enabled(
                !self.platform_access.busy
                    && !self.platform_access.request_id.trim().is_empty()
                    && !self.platform_access.command.trim().is_empty(),
                egui::Button::new("Run remote command"),
            )
            .clicked()
        {
            let mut command = vec![OsString::from(self.platform_access.command.trim())];
            command.extend(
                self.platform_access
                    .arguments
                    .lines()
                    .filter(|line| !line.is_empty())
                    .map(OsString::from),
            );
            self.start_access_job(AccessJob::Exec(
                self.platform_access.request_id.clone(),
                command,
            ));
        }
        if !self.platform_access.stdout.is_empty() {
            ui.collapsing("Command output", |ui| {
                ui.monospace(&self.platform_access.stdout);
            });
        }
        if !self.platform_access.stderr.is_empty() {
            ui.collapsing("Command errors", |ui| {
                ui.monospace(&self.platform_access.stderr);
            });
        }
        ui.separator();
        if ui
            .add_enabled(
                !self.platform_access.busy,
                egui::Button::new("Remove local SSH key and request proofs"),
            )
            .clicked()
        {
            self.start_access_job(AccessJob::RemoveKey);
        }
        ui.small(
            "Removing local keys/proofs does not revoke a grant already approved by an operator.",
        );
        if !self.platform_access.status_text.is_empty() {
            ui.label(&self.platform_access.status_text);
        }
    }

    fn start_platform_request(&mut self) {
        let mut capabilities = Vec::new();
        if self.platform_access.deploy {
            capabilities.push("vapor_deploy".to_owned());
        }
        if self.platform_access.service_control {
            capabilities.push("vapor_service_control".to_owned());
        }
        if self.platform_access.host_admin {
            capabilities.push("host_admin".to_owned());
        }
        let request = SshAccessRequest {
            purpose: self.platform_access.purpose.clone(),
            duration_hours: self.platform_access.duration_hours.max(1),
            capabilities,
        };
        self.platform_access.verification = None;
        self.platform_access.status_text =
            "Starting signed OpenSSH and Identity authorization…".to_owned();
        self.platform_access.busy = true;
        let (sender, receiver) = mpsc::channel();
        self.platform_access.receiver = Some(receiver);
        thread::spawn(move || {
            let access = match PlatformAccess::discover() {
                Ok(access) => access,
                Err(error) => {
                    let _ = sender.send(AccessEvent::Error(error.to_string()));
                    return;
                }
            };
            let mut flow = match access.begin_request(request) {
                Ok(flow) => flow,
                Err(error) => {
                    let _ = sender.send(AccessEvent::Error(error.to_string()));
                    return;
                }
            };
            let _ = sender.send(AccessEvent::RequestStarted {
                url: flow.verification_uri.clone(),
                code: flow.user_code.clone(),
            });
            loop {
                match access.advance_request(&mut flow) {
                    Ok(AuthorizationProgress::Waiting { poll_after }) => {
                        let _ = sender.send(AccessEvent::Waiting);
                        thread::sleep(poll_after.max(Duration::from_secs(1)));
                    }
                    Ok(AuthorizationProgress::Submitted(receipt)) => {
                        let _ = sender.send(AccessEvent::Complete(format!("SSH request {} submitted with status {}. Operator approval is still required.", receipt.id, receipt.status)));
                        let _ = sender.send(AccessEvent::Statuses(
                            access.list_status().unwrap_or_default(),
                        ));
                        break;
                    }
                    Ok(AuthorizationProgress::Denied) => {
                        let _ = sender.send(AccessEvent::Error(
                            "Identity authorization was denied.".to_owned(),
                        ));
                        break;
                    }
                    Ok(AuthorizationProgress::Expired) => {
                        let _ = sender.send(AccessEvent::Error(
                            "Identity authorization expired.".to_owned(),
                        ));
                        break;
                    }
                    Err(error) => {
                        let _ = sender.send(AccessEvent::Error(error.to_string()));
                        break;
                    }
                }
            }
        });
    }

    fn start_access_job(&mut self, job: AccessJob) {
        self.platform_access.busy = true;
        self.platform_access.status_text = "Working…".to_owned();
        let (sender, receiver) = mpsc::channel();
        self.platform_access.receiver = Some(receiver);
        thread::spawn(move || {
            let result = (|| {
                let access = PlatformAccess::discover().map_err(|error| error.to_string())?;
                match job {
                    AccessJob::Refresh => {
                        let _ = sender.send(AccessEvent::Statuses(
                            access.list_status().map_err(|error| error.to_string())?,
                        ));
                    }
                    AccessJob::Metadata => {
                        let fingerprint = access
                            .host_fingerprint()
                            .map_err(|error| error.to_string())?;
                        let _ = sender.send(AccessEvent::Fingerprint(fingerprint));
                    }
                    AccessJob::Trust(fingerprint) => {
                        let trusted = access
                            .trust_host(&fingerprint)
                            .map_err(|error| error.to_string())?;
                        let _ = sender.send(AccessEvent::Complete(format!(
                            "Pinned SSH host key {trusted}."
                        )));
                    }
                    AccessJob::Connect(id) => {
                        spawn_managed_ssh_terminal(&id)?;
                        let _ = sender.send(AccessEvent::Connected(
                            "Opened the managed SSH command in a native terminal.".to_owned(),
                        ));
                    }
                    AccessJob::Exec(id, command) => {
                        let output = access
                            .execute(&id, &command)
                            .map_err(|error| error.to_string())?;
                        let _ = sender.send(AccessEvent::Output(output));
                    }
                    AccessJob::RemoveKey => {
                        access.remove_key().map_err(|error| error.to_string())?;
                        let _ = sender.send(AccessEvent::Complete(
                            "Local key and request proofs removed. Existing grants are unaffected."
                                .to_owned(),
                        ));
                    }
                }
                Ok::<(), String>(())
            })();
            if let Err(error) = result {
                let _ = sender.send(AccessEvent::Error(error));
            }
        });
    }

    fn collect_platform_access_events(&mut self) {
        let Some(receiver) = self.platform_access.receiver.as_ref() else {
            return;
        };
        let mut disconnected = false;
        loop {
            match receiver.try_recv() {
                Ok(AccessEvent::RequestStarted { url, code }) => {
                    self.platform_access.verification = Some((url, code));
                    self.platform_access.status_text = "Waiting for Identity confirmation. Approve this exact request in the browser.".to_owned();
                }
                Ok(AccessEvent::Waiting) => {
                    self.platform_access.status_text =
                        "Identity confirmation is still pending…".to_owned();
                }
                Ok(AccessEvent::Fingerprint(fingerprint)) => {
                    self.platform_access.fingerprint = fingerprint;
                    self.platform_access.status_text =
                        "Review the displayed fingerprint, then confirm the pin explicitly."
                            .to_owned();
                    self.platform_access.busy = false;
                    disconnected = true;
                }
                Ok(AccessEvent::Statuses(statuses)) => {
                    self.platform_access.statuses = statuses;
                    self.platform_access.busy = false;
                    self.platform_access.status_text = "Request status refreshed.".to_owned();
                    disconnected = true;
                }
                Ok(AccessEvent::Output(output)) => {
                    self.platform_access.stdout =
                        String::from_utf8_lossy(&output.stdout).into_owned();
                    self.platform_access.stderr =
                        String::from_utf8_lossy(&output.stderr).into_owned();
                    self.platform_access.status_text = format!(
                        "Remote command exited with status {}.",
                        output.exit_code.unwrap_or(255)
                    );
                    self.platform_access.busy = false;
                    disconnected = true;
                }
                Ok(AccessEvent::Connected(message) | AccessEvent::Complete(message)) => {
                    self.platform_access.status_text = message;
                    self.platform_access.busy = false;
                    disconnected = true;
                }
                Ok(AccessEvent::Error(error)) => {
                    self.platform_access.status_text = error;
                    self.platform_access.busy = false;
                    disconnected = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.platform_access.busy = false;
                    disconnected = true;
                    break;
                }
            }
        }
        if disconnected {
            self.platform_access.receiver = None;
        }
    }
}

enum AccessJob {
    Refresh,
    Metadata,
    Trust(String),
    Connect(String),
    Exec(String, Vec<OsString>),
    RemoveKey,
}

fn spawn_managed_ssh_terminal(request_id: &str) -> Result<(), String> {
    let executable = std::env::current_exe()
        .map_err(|error| format!("could not locate Vapor Studio: {error}"))?;
    let cli_name = if cfg!(windows) { "vapor.exe" } else { "vapor" };
    let cli = executable
        .parent()
        .ok_or_else(|| "Vapor Studio has no application directory".to_owned())?
        .join(cli_name);
    if !cli.is_file() {
        return Err(format!(
            "Vapor CLI is missing beside Studio: {}",
            cli.display()
        ));
    }
    #[cfg(target_os = "linux")]
    {
        for (terminal, prefix) in [
            ("x-terminal-emulator", vec!["-e"]),
            ("gnome-terminal", vec!["--"]),
            ("konsole", vec!["-e"]),
            ("xterm", vec!["-e"]),
        ] {
            let result = Command::new(terminal)
                .args(prefix)
                .arg(&cli)
                .args(["platform", "ssh", "connect", request_id])
                .spawn();
            if result.is_ok() {
                return Ok(());
            }
        }
        Err("No supported terminal emulator was found. Run `vapor platform ssh connect <request-id>` in a terminal.".to_owned())
    }
    #[cfg(windows)]
    {
        let terminal = Command::new("wt.exe")
            .args(["new-tab"])
            .arg(&cli)
            .args(["platform", "ssh", "connect", request_id])
            .spawn();
        if terminal.is_ok() {
            return Ok(());
        }
        Command::new("cmd.exe")
            .arg("/K")
            .arg(&cli)
            .args(["platform", "ssh", "connect", request_id])
            .spawn()
            .map(|_| ())
            .map_err(|error| {
                format!("could not open Windows Terminal or a new command window: {error}")
            })
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = (Command::new(""), cli, request_id);
        Err("Native SSH terminal launch is not implemented for this platform.".to_owned())
    }
}

fn page_header(ui: &mut egui::Ui, title: &str, subtitle: &str, description: &str) {
    ui.heading(title);
    ui.label(subtitle);
    ui.small(description);
}
