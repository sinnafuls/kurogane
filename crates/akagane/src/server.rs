//! One task per server owns its state, so what happens to it happens one thing at a time.

use std::{io, sync::Arc, time::Duration};

use bollard::models::ContainerStateStatusEnum;
use kurogane_core::lifecycle::{CrashBackoff, Event, State};
use kurogane_proto::v1::{
    BackupMade, Command, CommandOutcome, CommandResult, FileJobStatus, FileOutcome, PowerAction,
    PrivateNetworkState, ServerSpec, ServerStatus, command::Action, stop_method::Method,
};
use tokio::{
    sync::{mpsc, oneshot},
    time::Instant,
};
use uuid::Uuid;

use crate::{
    backups::{self, Departure, Exchange, Restore},
    console::{Console, MAX_LINE_BYTES, now_ms},
    docker::Kind,
    files::{Files, Freeze},
    jobs::{self, Context, Job, JobEnd, JobEvent},
    node::Node,
    private_network::{self, Membership, Wanted},
    requests,
    sleep::{self, Sleeper, Want},
    spec,
    store::Record,
    tree::{MAX_ENTRIES, Usage},
};

/// How long a server over its disk limit gets to stop: it may go on writing meanwhile.
const OVER_LIMIT_GRACE: Duration = Duration::from_secs(10);
/// How long before the end a crash report may have been written to be about that end. Some mods
/// write one and go on, and a stop typed into the console much later is not a crash.
const REPORT_BEFORE_END: Duration = Duration::from_secs(120);
/// Between two looks at whether a container is on the private network it should be on.
const PRIVATE_CHECK: Duration = Duration::from_secs(5);

/// Whether the game wrote a crash report as it ended. Paper ends with exit code 0 then.
fn left_crash_report(files: &Files, since_ms: i64) -> bool {
    let written = |folder: &str, is_report: fn(&str) -> bool| {
        files.read_dir(folder).is_ok_and(|entries| {
            entries.flatten().any(|entry| {
                entry.name.to_str().is_some_and(is_report) && entry.meta.modified_ms() >= since_ms
            })
        })
    };
    written("crash-reports", |name| name.ends_with(".txt"))
        || written("", |name| {
            name.starts_with("hs_err_pid") && name.ends_with(".log")
        })
}

pub enum Message {
    Command(Box<Command>, oneshot::Sender<CommandResult>),
    /// A periodic measurement found the server over its disk limit, or could not tell.
    OverDisk(io::Result<Usage>),
    Restore(Box<Restore>),
    /// A backup of a server that is about to leave this node.
    Leave(Box<Departure>),
    /// Nobody has played for as long as the server waits before it sleeps.
    Slept,
    /// Someone joins the sleeping server. The answer says whether it can start.
    Join(oneshot::Sender<bool>),
    /// They were told that it does.
    Wake,
    /// Something is to be asked of the running game at this port. The answer is its container,
    /// or why nothing is asked.
    Port {
        port: u32,
        udp: bool,
        answer: oneshot::Sender<Result<String, &'static str>>,
    },
}

#[derive(Clone, Copy, PartialEq)]
enum Doing {
    Nothing,
    Running,
    Installing,
    /// An install that nothing watches any more is being ended.
    Clearing,
    Removing,
    Restoring,
    /// Packing to move, which nothing may disturb.
    Leaving,
}

pub fn outcome(
    command_id: &str,
    outcome: CommandOutcome,
    detail: impl Into<String>,
) -> CommandResult {
    CommandResult {
        command_id: command_id.to_owned(),
        outcome: outcome.into(),
        detail: detail.into(),
    }
}

type Answer = Result<(), (CommandOutcome, String)>;

fn conflict(text: &str) -> (CommandOutcome, String) {
    (CommandOutcome::Conflict, text.into())
}

pub fn status(id: Uuid, record: &Record) -> ServerStatus {
    ServerStatus {
        server_id: id.to_string(),
        state: kurogane_proto::v1::ServerState::from(record.state).into(),
        changed_at_ms: record.changed_at_ms,
        started_at_ms: record.started_at_ms.filter(|_| record.state.is_live()),
        exit_code: record.exit_code,
        out_of_memory: record.out_of_memory,
        problem: record.problem.clone(),
        asleep: record.asleep && record.state == State::Offline,
        private_network: None,
    }
}

/// An install, a reinstall or a removal holds the server's files.
pub fn files_busy(record: &Record) -> bool {
    record.deleting || record.state == State::Installing
}

pub struct Server {
    node: Arc<Node>,
    id: Uuid,
    spec: ServerSpec,
    record: Record,
    console: Arc<Console>,
    files: Files,
    job: Option<Job>,
    doing: Doing,
    container: Option<String>,
    input: Option<mpsc::Sender<String>>,
    kill_at: Option<Instant>,
    /// Over the disk limit, so it is not given long to stop.
    hurried: bool,
    /// Why the last removal failed.
    removal_problem: Option<String>,
    /// The job of the restore that is under way.
    /// A restore or an import under way, and whether it is an import.
    restoring: Option<(FileJobStatus, bool)>,
    /// The job of packing to move, and what keeps the files as they are meanwhile.
    leaving: Option<(FileJobStatus, Freeze)>,
    /// What watches the running game, or listens in its place.
    sleeper: Sleeper,
    /// The private network the settings ask for.
    private: Membership,
    /// Whether it was joined. None while that is not yet known.
    joined: Option<bool>,
    /// When the containers' networks are looked at next. None with nothing to see to.
    private_at: Option<Instant>,
    private_problem: Option<String>,
}

impl Server {
    pub fn new(
        node: Arc<Node>,
        id: Uuid,
        spec: ServerSpec,
        record: Record,
        console: Arc<Console>,
        files: Files,
    ) -> Self {
        let private = Arc::new(tokio::sync::Mutex::new(wanted(&spec)));
        Self {
            node,
            id,
            spec,
            record,
            console,
            files,
            job: None,
            doing: Doing::Nothing,
            container: None,
            input: None,
            kill_at: None,
            hurried: false,
            removal_problem: None,
            restoring: None,
            leaving: None,
            sleeper: Sleeper::default(),
            private,
            joined: None,
            // Also with none: it may have left while the daemon was not running.
            private_at: Some(Instant::now()),
            private_problem: None,
        }
    }

    fn context(&self) -> Context {
        Context {
            engine: self.node.engine.clone(),
            console: self.console.clone(),
            server: self.id,
            files: self.files.clone(),
            private: self.private.clone(),
        }
    }

    async fn save(&self) {
        if let Err(error) = self
            .node
            .store
            .save(self.id, &self.spec, &self.record)
            .await
        {
            tracing::error!(server = %self.id, %error, "could not store the server's state");
        }
    }

    fn publish(&self) {
        let restoring = self.doing == Doing::Restoring;
        self.files.set_busy(files_busy(&self.record) || restoring);
        let container = self
            .container
            .clone()
            .filter(|_| self.record.state.is_live());
        let mut status = status(self.id, &self.record);
        let wanted = wanted(&self.spec);
        status.private_network =
            wanted
                .as_ref()
                .zip(self.joined)
                .map(|(wanted, applied)| PrivateNetworkState {
                    network_id: wanted.network.to_string(),
                    alias: wanted.alias.clone(),
                    applied,
                });
        let network = wanted.map(|wanted| wanted.network);
        self.node
            .publish(status, container, self.spec.limits, network);
    }

    /// Takes in a change of the settings' private network, and acts on it at once.
    async fn follow_private(&mut self) {
        let wanted = wanted(&self.spec);
        // Waits for a start that is under way.
        let private = self.private.clone();
        let mut held = private.lock().await;
        if *held == wanted {
            return;
        }
        *held = wanted;
        drop(held);
        self.joined = None;
        // Before anything is done, so that the network is not removed as unused meanwhile.
        self.publish();
        self.sync_private().await;
    }

    /// Puts the container on the network it should be on and takes it off any other. What
    /// fails is tried again.
    async fn sync_private(&mut self) {
        if self.record.deleting {
            self.private_at = None;
            return;
        }
        let private = self.private.clone();
        let wanted = private.lock().await;
        let done = self
            .node
            .engine
            .sync_private(self.id, wanted.as_ref())
            .await;
        let member = wanted.is_some();
        drop(wanted);
        self.joined = member.then_some(done.is_ok());
        self.private_at = (member || done.is_err()).then(|| Instant::now() + PRIVATE_CHECK);
        let problem = done.err();
        if self.private_problem != problem {
            if let Some(problem) = &problem {
                tracing::warn!(server = %self.id, %problem, "private network");
                self.console
                    .say(format!("Private network: {problem}"))
                    .await;
            }
            self.private_problem = problem;
        }
        self.publish();
    }

    /// Stores the state and tells the panel.
    async fn changed(&mut self) {
        self.record.changed_at_ms = now_ms();
        self.save().await;
        self.publish();
    }

    /// Off, with nothing being done to it.
    fn idle_and_off(&self) -> bool {
        // One that was moved here was never installed here.
        let off = matches!(
            self.record.state,
            State::Created | State::Offline | State::Crashed | State::InstallFailed
        );
        off && !self.record.deleting && self.doing == Doing::Nothing
    }

    async fn cancel_restart(&mut self) {
        if self.record.restart_at_ms.take().is_some() {
            self.save().await;
            let line = "The automatic restart was cancelled";
            self.console.say(line).await;
        }
    }

    /// Packs the server to be moved. Nothing that began before this changes its files any
    /// more, also not afterwards: the panel deletes them here once it has the backup.
    async fn leave(&mut self, departure: Departure) {
        if !self.idle_and_off() {
            departure.refuse();
            return;
        }
        self.cancel_restart().await;
        let status = departure.status.clone();
        requests::begun(&self.node, &status).await;
        // Frozen before the fence, so that nothing comes in between.
        self.leaving = Some((status, self.files.freeze()));
        self.files.fence();
        self.begin(Doing::Leaving, backups::depart(departure));
    }

    async fn left(&mut self, done: Result<Option<BackupMade>, String>) {
        if let Some((status, frozen)) = self.leaving.take() {
            // Also what was asked for while it was packed. Only then may new changes come.
            self.files.fence();
            drop(frozen);
            // What has moved away does not wake here.
            if done.is_ok() {
                self.forget_sleep().await;
            }
            requests::finish(&self.node, status, done).await;
        }
    }

    /// Puts a backup in the place of the server's files.
    async fn restore(&mut self, restore: Restore) {
        let status = restore.status.clone();
        if !self.idle_and_off() {
            {
                let mut shared = self.node.shared();
                shared.jobs.unclaim(&status.job_id);
                if let Ok(id) = Uuid::parse_str(&status.job_id) {
                    shared.creating.remove(&id);
                }
            }
            let why = "The server has to be off, with nothing else being done to it";
            requests::answer(&self.node, &status.job_id, FileOutcome::Busy, why);
            return;
        }
        self.cancel_restart().await;
        requests::begun(&self.node, &status).await;
        let imports = restore.imports();
        self.console
            .say(if imports {
                "Importing files"
            } else {
                "Restoring a backup"
            })
            .await;
        self.restoring = Some((status, imports));
        // The job waits for changes under way, so no other may begin after that.
        self.files.set_busy(true);
        let job = backups::restore(self.node.clone(), self.context(), restore);
        self.begin(Doing::Restoring, job);
        self.publish();
    }

    async fn restored(&mut self, done: Result<Option<BackupMade>, String>) {
        let Some((status, imports)) = self.restoring.take() else {
            return;
        };
        let worked = done.is_ok();
        match &done {
            Ok(_) => {
                self.files.replaced();
                backups::restored(&mut self.record);
                self.save().await;
                let line = if imports { "Imported" } else { "Restored" };
                self.console.say(line).await;
            }
            Err(problem) => {
                let what = if imports {
                    "The files were not imported"
                } else {
                    "The backup was not restored"
                };
                let line = format!("{what}: {problem}");
                self.console.say(line).await;
            }
        }
        self.publish();
        requests::finish(&self.node, status, done).await;
        // Last, so that a daemon that is stopped before this says the same when it starts.
        if worked && let Err(error) = Exchange::new(&self.node.engine, self.id).unmark() {
            tracing::error!(server = %self.id, %error, "could not remove a restore's marker");
        }
    }

    /// Moves the lifecycle on. Callers check first, so a refusal is a bug worth seeing.
    async fn apply(&mut self, event: Event) {
        match self.record.state.next(event) {
            Ok(state) => {
                tracing::info!(
                    server = %self.id,
                    from = self.record.state.as_str(),
                    to = state.as_str(),
                );
                self.record.state = state;
                self.changed().await;
            }
            Err(rejected) => tracing::error!(server = %self.id, ?rejected, "not a transition"),
        }
    }

    /// Cancels the job and waits until it has let go of the server.
    async fn interrupt(&mut self) {
        if let Some(job) = self.job.take() {
            job.cancel.cancel();
            if let Err(error) = job.handle.await {
                tracing::error!(server = %self.id, %error, "a job failed");
            }
        }
        self.doing = Doing::Nothing;
        self.input = None;
        self.kill_at = None;
        // Only a removal ends a restore.
        if let Some((status, _)) = self.restoring.take() {
            let ended = Err("The server was deleted".to_owned());
            requests::finish(&self.node, status, ended).await;
        }
        if let Some((status, _frozen)) = self.leaving.take() {
            let ended = Err("The server was deleted".to_owned());
            requests::finish(&self.node, status, ended).await;
        }
    }

    fn begin(&mut self, doing: Doing, job: Job) {
        self.doing = doing;
        self.job = Some(job);
    }

    fn disk_limit(&self) -> u64 {
        self.spec.limits.unwrap_or_default().disk_bytes
    }

    async fn start(&mut self) -> Answer {
        if self.record.state.next(Event::Start).is_err() {
            return Err(conflict(
                "The server cannot be started in its current state",
            ));
        }
        // A server that was never installed has nothing to measure.
        if let Some(measured) = self.node.measure(self.id).await
            && let Some(text) = over_limit(&measured, self.disk_limit())
        {
            self.console.say(format!("Not started: {text}")).await;
            return Err((CommandOutcome::Failed, text));
        }
        self.hurried = false;
        self.record.restart_at_ms = None;
        self.record.then_start = false;
        self.record.exit_code = None;
        self.record.out_of_memory = false;
        self.record.problem.clear();
        self.record.asleep = false;
        // Docker takes the port next.
        self.sleeper.stop().await;
        self.record.first_seq = self.console.next_seq().await;
        self.record.oom_kills = self.node.engine.oom_kills(self.id);
        self.apply(Event::Start).await;
        let job = jobs::start(self.context(), self.spec.clone());
        self.begin(Doing::Running, job);
        Ok(())
    }

    fn stop_timeout(&self) -> Duration {
        let seconds = self.spec.stop.as_ref().map_or(0, |s| s.timeout_seconds);
        Duration::from_secs(seconds.into())
    }

    /// Asks the game to stop, and arms the timer that kills it.
    async fn ask_to_stop(&mut self) {
        // Without the input the server was only just found again: see `event`.
        let (Some(container), true) = (self.container.clone(), self.input.is_some()) else {
            return;
        };
        let mut wait = self.stop_timeout();
        if self.hurried {
            wait = wait.min(OVER_LIMIT_GRACE);
        }
        self.kill_at = Some(Instant::now() + wait);
        match self.spec.stop.as_ref().and_then(|s| s.method.clone()) {
            Some(Method::Command(command)) => {
                let sent = self
                    .input
                    .as_ref()
                    .is_some_and(|i| i.try_send(command).is_ok());
                if !sent {
                    self.node.engine.signal(&container, "SIGTERM").await;
                }
            }
            Some(Method::Signal(signal)) => self.node.engine.signal(&container, &signal).await,
            None => self.node.engine.signal(&container, "SIGTERM").await,
        }
    }

    /// Makes a sleeping server, or one going to sleep, a plainly stopped one. Says whether
    /// there was one.
    async fn forget_sleep(&mut self) -> bool {
        let was = std::mem::take(&mut self.record.asleep);
        if was {
            self.changed().await;
        }
        was
    }

    /// The container to ask at `port`, which has to be one of the server's own.
    fn asked_at(&self, port: u32, udp: bool) -> Result<String, &'static str> {
        if !self
            .spec
            .ports
            .iter()
            .any(|own| own.port == port && own.udp == udp)
        {
            return Err("That is not one of the server's ports.");
        }
        self.container
            .clone()
            .filter(|_| self.record.state == State::Running)
            .ok_or("The server is not running.")
    }

    /// What `sleeper` is to do.
    fn sleeping(&self) -> Option<Want> {
        let sleep = self.spec.sleep.as_ref()?;
        let port = u16::try_from(sleep.port).ok()?;
        if self.record.deleting {
            return None;
        }
        // Also while something else holds it: whoever joins then is told to wait.
        if self.record.asleep && !self.record.state.is_live() {
            let ip = sleep.ip.parse().ok()?;
            return Some(Want::Listen { ip, port });
        }
        let container = self.container.clone()?;
        (self.record.state == State::Running).then(|| Want::Watch {
            container,
            port,
            after: Duration::from_secs(sleep.after_seconds.into()),
        })
    }

    async fn follow_sleep(&mut self) {
        let want = self.sleeping();
        let (node, console, files) = (&self.node, &self.console, &self.files);
        let server = self.id;
        self.sleeper
            .follow(want, || sleep::Context {
                node: node.clone(),
                server,
                console: console.clone(),
                files: files.clone(),
            })
            .await;
    }

    async fn slept(&mut self) {
        let Some(sleep) = &self.spec.sleep else {
            return;
        };
        if self.record.state != State::Running || self.record.deleting {
            return;
        }
        let minutes = sleep.after_seconds / 60;
        let line = format!("Nobody has played for {minutes} minutes, so the server goes to sleep");
        self.console.say(line).await;
        self.record.asleep = true;
        if let Err((_, problem)) = self.stop_game(false).await {
            tracing::warn!(server = %self.id, %problem, "could not stop");
        }
    }

    /// Whether the server is asleep and nothing keeps it from starting.
    fn can_wake(&self) -> bool {
        let id = self.id.to_string();
        self.record.asleep && self.idle_and_off() && !self.node.shared().jobs.running(&id)
    }

    async fn wake(&mut self) {
        if !self.can_wake() {
            return;
        }
        self.console
            .say("Someone joined, so the server starts")
            .await;
        if let Err((_, problem)) = self.start().await {
            tracing::warn!(server = %self.id, %problem, "could not wake");
        }
    }

    async fn stop(&mut self, then_start: bool) -> Answer {
        // Asked for by someone, a stop is not a sleep.
        if !then_start && self.forget_sleep().await && self.record.state != State::Running {
            return Ok(());
        }
        self.stop_game(then_start).await
    }

    async fn stop_game(&mut self, then_start: bool) -> Answer {
        if self.record.restart_at_ms.is_some() && !then_start {
            self.record.restart_at_ms = None;
            self.save().await;
            self.console
                .say("The automatic restart was cancelled")
                .await;
            return Ok(());
        }
        if self.record.state.next(Event::Stop).is_err() {
            return Err(conflict(
                "The server is not running, or is already stopping",
            ));
        }
        self.record.then_start = then_start;
        self.apply(Event::Stop).await;
        if self.container.is_none() {
            // Nothing runs yet, so there is nothing to ask.
            self.interrupt().await;
            self.remove_leftover().await;
            self.apply(Event::Exited { code: 0 }).await;
            self.after_stop().await;
        } else {
            self.ask_to_stop().await;
        }
        Ok(())
    }

    /// Starts again if the stop that just ended was the first half of a restart.
    async fn after_stop(&mut self) {
        if std::mem::take(&mut self.record.then_start)
            && let Err((_, problem)) = Box::pin(self.start()).await
        {
            tracing::warn!(server = %self.id, %problem, "could not restart");
            self.save().await;
        }
    }

    async fn remove_leftover(&self) {
        if let Err(problem) = self.node.engine.remove(self.id, Kind::Run).await {
            tracing::warn!(server = %self.id, %problem, "could not remove the container");
        }
    }

    async fn kill(&mut self) -> Answer {
        if self.forget_sleep().await && !self.record.state.is_live() {
            return Ok(());
        }
        if self.record.restart_at_ms.take().is_some() {
            self.save().await;
            self.console
                .say("The automatic restart was cancelled")
                .await;
            return Ok(());
        }
        if !self.record.state.is_live() {
            return Err(conflict("The server is not running"));
        }
        let mut ended = false;
        if let Some(container) = self.container.clone() {
            self.node.engine.signal(&container, "SIGKILL").await;
            // Lets the job read the last lines and report how the container ended.
            if let Some(job) = &mut self.job
                && let Ok(end) = tokio::time::timeout(Duration::from_secs(5), &mut job.handle).await
            {
                self.job = None;
                if let Ok(JobEnd::Exited {
                    code,
                    out_of_memory,
                }) = end
                {
                    ended = true;
                    self.record.exit_code = Some(code);
                    self.record.out_of_memory = out_of_memory;
                }
            }
        }
        if !ended {
            self.interrupt().await;
            // Also catches a container created while the job was being cancelled.
            if let Err(problem) = self.node.engine.remove(self.id, Kind::Run).await {
                // Picks the server up again, since it may still be running.
                self.recover().await;
                return Err((CommandOutcome::Failed, problem));
            }
        }
        self.doing = Doing::Nothing;
        self.input = None;
        self.kill_at = None;
        self.container = None;
        self.record.then_start = false;
        self.apply(Event::Kill).await;
        Ok(())
    }

    async fn install(&mut self) -> Answer {
        let event = if self.record.state == State::Created {
            Event::Install
        } else {
            Event::Reinstall
        };
        if self.record.state.next(event).is_err() {
            return Err(conflict(
                "The server cannot be installed in its current state",
            ));
        }
        self.record.restart_at_ms = None;
        self.record.exit_code = None;
        self.record.out_of_memory = false;
        self.record.problem.clear();
        self.apply(event).await;
        self.console.say("Installing").await;
        let job = jobs::install(self.context(), self.spec.clone());
        self.begin(Doing::Installing, job);
        Ok(())
    }

    fn input(&mut self, line: String) -> Answer {
        if line.len() > MAX_LINE_BYTES || line.contains(['\n', '\r', '\0']) {
            return Err((
                CommandOutcome::Invalid,
                "A console command is one short line".into(),
            ));
        }
        let Some(input) = self.input.as_ref().filter(|_| self.record.state.is_live()) else {
            return Err(conflict("The server is not running"));
        };
        input.try_send(line).map_err(|_| {
            (
                CommandOutcome::Failed,
                "The server is not reading its input".into(),
            )
        })
    }

    async fn delete(&mut self) -> Answer {
        let failed = self.removal_problem.take();
        if self.doing != Doing::Removing {
            self.record.deleting = true;
            // The job that removes them waits for changes under way.
            self.files.set_busy(true);
            self.record.restart_at_ms = None;
            self.record.then_start = false;
            self.record.asleep = false;
            self.save().await;
            self.sleeper.stop().await;
            self.interrupt().await;
            let job = jobs::remove(self.context());
            self.begin(Doing::Removing, job);
        }
        match failed {
            Some(problem) => Err((CommandOutcome::Failed, problem)),
            None => Ok(()),
        }
    }

    async fn command(&mut self, command: Command) -> CommandResult {
        let store = self.node.store.clone();
        match store.result(&command.id).await {
            Ok(Some(earlier)) => return earlier,
            Ok(None) => {}
            Err(error) => tracing::error!(%error, "could not look up a command"),
        }
        let answer = match command.action {
            Some(Action::Delete(_)) => self.delete().await,
            _ if self.record.deleting => Err(conflict("The server is being deleted")),
            Some(Action::Apply(new)) => match spec::check(&new) {
                Ok(()) => {
                    self.spec = new;
                    if self.spec.sleep.is_none() {
                        self.forget_sleep().await;
                    }
                    self.save().await;
                    self.publish();
                    self.follow_private().await;
                    Ok(())
                }
                Err(problem) => Err((CommandOutcome::Invalid, problem)),
            },
            _ if self.doing == Doing::Restoring => Err(conflict("The server is being restored")),
            _ if self.doing == Doing::Leaving => Err(conflict("The server is being moved")),
            Some(Action::Install(_)) => self.install().await,
            Some(Action::Input(line)) => self.input(line),
            Some(Action::Power(power)) => match PowerAction::try_from(power) {
                Ok(PowerAction::Start) => {
                    // Also when it is then refused: someone wants it awake.
                    if self.record.state == State::Offline {
                        self.forget_sleep().await;
                    }
                    self.start().await
                }
                Ok(PowerAction::Stop) => self.stop(false).await,
                Ok(PowerAction::Restart) => self.stop(true).await,
                Ok(PowerAction::Kill) => self.kill().await,
                _ => Err((CommandOutcome::Invalid, "Unknown power action".into())),
            },
            None => Err((CommandOutcome::Invalid, "Unknown command".into())),
        };
        let result = match answer {
            Ok(()) => outcome(&command.id, CommandOutcome::Accepted, ""),
            Err((code, detail)) => outcome(&command.id, code, detail),
        };
        if let Err(error) = store.remember(&result).await {
            tracing::error!(%error, "could not remember a command");
        }
        result
    }

    async fn exited(&mut self, code: i64, out_of_memory: bool) {
        let uptime = self.record.started_at_ms.map_or(Duration::ZERO, |at| {
            Duration::from_millis(u64::try_from(now_ms() - at).unwrap_or(0))
        });
        let counted = self.node.engine.oom_kills(self.id) > self.record.oom_kills;
        if counted && !out_of_memory {
            tracing::info!(server = %self.id, "Docker missed an out-of-memory kill");
        }
        let out_of_memory = out_of_memory || counted;
        self.record.exit_code = Some(code);
        self.record.out_of_memory = out_of_memory;
        self.container = None;
        self.input = None;
        self.kill_at = None;
        if !self.record.state.is_live() {
            self.changed().await;
            return;
        }
        // The kernel may have killed a child while the process Docker watches ended well.
        let code = if out_of_memory && code == 0 {
            137
        } else {
            code
        };
        if out_of_memory {
            self.console.say("Stopped: out of memory").await;
        }
        let stopping = self.record.state == State::Stopping;
        let reported = code == 0 && !stopping && self.reported_crash().await;
        let event = Event::Exited {
            code: if reported { 1 } else { code },
        };
        self.apply(event).await;
        if stopping {
            self.after_stop().await;
        } else if self.record.state == State::Crashed {
            let mut backoff = CrashBackoff::from_restarts(self.record.restarts);
            let delay = backoff.crashed(uptime);
            self.record.restarts = backoff.restarts();
            self.record.restart_at_ms =
                delay.map(|d| now_ms() + i64::try_from(d.as_millis()).unwrap_or(0));
            self.save().await;
            let how = if reported {
                "Crashed and wrote a crash report".to_owned()
            } else {
                format!("Crashed with exit code {code}")
            };
            self.console
                .say(match delay {
                    Some(delay) => {
                        format!("{how}. Starting again in {} seconds", delay.as_secs())
                    }
                    None => format!("{how}. It keeps crashing, so it stays stopped"),
                })
                .await;
        }
    }

    async fn reported_crash(&self) -> bool {
        let window = i64::try_from(REPORT_BEFORE_END.as_millis()).unwrap_or(i64::MAX);
        let since = (now_ms() - window).max(self.record.started_at_ms.unwrap_or(0));
        let files = self.files.clone();
        tokio::task::spawn_blocking(move || left_crash_report(&files, since))
            .await
            .unwrap_or(false)
    }

    /// Returns false once the server is gone.
    async fn finished(&mut self, end: JobEnd) -> bool {
        let doing = self.doing;
        self.job = None;
        self.doing = Doing::Nothing;
        let end = match end {
            // It ended without saying how.
            JobEnd::Failed(problem) if doing == Doing::Restoring => JobEnd::Restored(Err(problem)),
            JobEnd::Failed(problem) if doing == Doing::Leaving => JobEnd::Packed(Err(problem)),
            end => end,
        };
        match end {
            JobEnd::Restored(done) => self.restored(done).await,
            JobEnd::Packed(done) => self.left(done).await,
            JobEnd::Exited {
                code,
                out_of_memory,
            } => self.exited(code, out_of_memory).await,
            JobEnd::Failed(problem) => {
                self.console
                    .say(format!("Could not start: {problem}"))
                    .await;
                self.remove_leftover().await;
                self.container = None;
                self.input = None;
                self.kill_at = None;
                self.record.problem = problem;
                // Starting again would fail the same way, so no restart is planned.
                if self.record.state.is_live() {
                    self.record.then_start = false;
                    self.apply(Event::Exited { code: -1 }).await;
                }
            }
            JobEnd::Installed(Ok(())) => {
                self.console.say("Installed").await;
                self.apply(Event::InstallSucceeded).await;
            }
            JobEnd::Installed(Err(problem)) => self.install_failed(problem).await,
            JobEnd::Removed(Ok(())) => match self.node.store.forget(self.id).await {
                Ok(()) => return false,
                Err(error) => self.removal_problem = Some(error.to_string()),
            },
            JobEnd::Removed(Err(problem)) => {
                tracing::error!(server = %self.id, %problem, "could not delete");
                self.removal_problem = Some(problem);
            }
            JobEnd::Cancelled => {
                tracing::error!(server = %self.id, "a job ended without being asked to");
                // Also when clearing up after one: it is still installing.
                if matches!(doing, Doing::Installing | Doing::Clearing) {
                    let problem = "The install stopped unexpectedly";
                    let job = jobs::clear_up(self.context(), problem.into());
                    self.begin(Doing::Clearing, job);
                }
            }
        }
        true
    }

    async fn install_failed(&mut self, problem: String) {
        self.console.say(format!("Install failed: {problem}")).await;
        self.record.problem = problem;
        self.record.asleep = false;
        self.apply(Event::InstallFailed).await;
    }

    async fn event(&mut self, event: JobEvent) {
        match event {
            JobEvent::Started {
                container,
                started_at_ms,
                input,
            } => {
                self.container = Some(container);
                self.input = Some(input);
                self.record.started_at_ms = Some(started_at_ms);
                self.save().await;
                self.publish();
                // A stop asked for before there was a container to ask.
                if self.record.state == State::Stopping && self.kill_at.is_none() {
                    self.ask_to_stop().await;
                }
            }
            JobEvent::Ready => {
                if self.record.state == State::Starting {
                    self.apply(Event::Ready).await;
                }
            }
        }
    }

    async fn too_big(&mut self, measured: io::Result<Usage>) {
        // Looked at again: the limit may have been raised since.
        let Some(text) = over_limit(&measured, self.disk_limit()) else {
            return;
        };
        if self.record.deleting {
            return;
        }
        if self.doing == Doing::Installing {
            self.interrupt().await;
            let job = jobs::clear_up(self.context(), text);
            self.begin(Doing::Clearing, job);
        } else if matches!(self.record.state, State::Starting | State::Running) {
            self.hurried = true;
            self.console.say(format!("Stopping: {text}")).await;
            self.record.problem = text;
            if let Err((_, problem)) = self.stop(false).await {
                tracing::warn!(server = %self.id, %problem, "could not stop");
            }
        } else if self.record.state == State::Stopping && !self.hurried {
            self.hurried = true;
            self.console.say(format!("Stopping: {text}")).await;
            self.record.problem = text;
            self.save().await;
            let soon = Instant::now() + OVER_LIMIT_GRACE;
            self.kill_at = self.kill_at.map(|at| at.min(soon));
        }
    }

    /// Picks up where the daemon left off.
    async fn recover(&mut self) {
        if self.record.deleting {
            let job = jobs::remove(self.context());
            self.begin(Doing::Removing, job);
            return;
        }
        if self.record.state == State::Installing {
            let problem = "The daemon restarted during the install";
            let job = jobs::clear_up(self.context(), problem.into());
            self.begin(Doing::Clearing, job);
            return;
        }
        if !self.record.state.is_live() {
            self.after_stop().await;
            return;
        }
        let found = loop {
            match self.node.engine.find(self.id, Kind::Run).await {
                Ok(found) => break found,
                // Without Docker nothing is known about the server, so nothing is claimed.
                Err(problem) => {
                    tracing::error!(server = %self.id, %problem, "waiting for Docker");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
        };
        let status = found
            .as_ref()
            .and_then(|c| c.state.as_ref())
            .and_then(|s| s.status);
        let never_started = status == Some(ContainerStateStatusEnum::CREATED);
        match found.and_then(|c| c.id) {
            // Also read when it has exited: its last lines and exit code are there.
            Some(container) if !never_started => {
                self.container = Some(container.clone());
                let starting = self.record.state == State::Starting;
                let job = jobs::resume(
                    self.context(),
                    self.spec.clone(),
                    container,
                    starting,
                    self.record.first_seq,
                );
                self.begin(Doing::Running, job);
            }
            _ if self.record.state == State::Starting => {
                // The machine may have restarted, and the kernel's count with it.
                self.record.oom_kills = self.node.engine.oom_kills(self.id);
                self.save().await;
                let job = jobs::start(self.context(), self.spec.clone());
                self.begin(Doing::Running, job);
            }
            _ => {
                self.console.say("The server's container is gone").await;
                self.remove_leftover().await;
                self.apply(Event::Kill).await;
                self.after_stop().await;
            }
        }
    }

    pub async fn run(mut self, mut mailbox: mpsc::Receiver<Message>) {
        self.recover().await;
        self.publish();
        loop {
            self.follow_sleep().await;
            // No delay is longer than a minute, whatever was done to the clock meanwhile.
            let restart_at = self.record.restart_at_ms.map(|at| {
                let wait = u64::try_from(at - now_ms()).unwrap_or(0).min(60_000);
                Instant::now() + Duration::from_millis(wait)
            });
            let kill_at = self.kill_at;
            tokio::select! {
                biased;
                // A job's events come before its end.
                next = next(&mut self.job) => match next {
                    Next::Event(event) => self.event(event).await,
                    Next::End(end) => {
                        if !self.finished(end).await {
                            break;
                        }
                    }
                },
                message = mailbox.recv() => match message {
                    Some(Message::Command(command, reply)) => {
                        let result = self.command(*command).await;
                        // The connection that asked may be gone; the result is stored.
                        let _ = reply.send(result);
                    }
                    Some(Message::OverDisk(measured)) => self.too_big(measured).await,
                    Some(Message::Restore(restore)) => self.restore(*restore).await,
                    Some(Message::Leave(departure)) => self.leave(*departure).await,
                    Some(Message::Slept) => self.slept().await,
                    Some(Message::Join(reply)) => {
                        let _ = reply.send(self.can_wake());
                    }
                    Some(Message::Wake) => self.wake().await,
                    Some(Message::Port { port, udp, answer }) => {
                        let _ = answer.send(self.asked_at(port, udp));
                    }
                    None => break,
                },
                () = sleep_until(self.private_at) => self.sync_private().await,
                () = sleep_until(restart_at) => {
                    self.record.restart_at_ms = None;
                    if let Err((_, problem)) = self.start().await {
                        tracing::warn!(server = %self.id, %problem, "no automatic restart");
                        self.save().await;
                    }
                }
                () = sleep_until(kill_at) => {
                    self.kill_at = None;
                    self.console.say("It did not stop in time, so it was killed").await;
                    if let Some(container) = &self.container {
                        self.node.engine.signal(container, "SIGKILL").await;
                    }
                }
            }
        }
        self.node.gone(self.id);
    }
}

/// The private network the settings ask for. They were checked before they were stored.
fn wanted(spec: &ServerSpec) -> Option<Wanted> {
    private_network::parse(spec).ok().flatten()
}

/// Why a server is over its limit, if it is. One that cannot be measured counts as over.
/// `extensions/console-doctor` recognises the last two texts in the console.
pub fn over_limit(measured: &io::Result<Usage>, limit: u64) -> Option<String> {
    const MIB: u64 = 1024 * 1024;
    match measured {
        Err(error) => Some(format!(
            "The server's disk use could not be measured, so it counts as over its limit: {error}"
        )),
        Ok(usage) if usage.entries > MAX_ENTRIES => Some(format!(
            "The server has more than {MAX_ENTRIES} files and folders"
        )),
        Ok(usage) if usage.bytes > limit => Some(format!(
            "The server uses {} MiB of disk, more than its limit of {} MiB",
            usage.bytes.div_ceil(MIB),
            limit / MIB
        )),
        Ok(_) => None,
    }
}

async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

enum Next {
    Event(JobEvent),
    End(JobEnd),
}

/// The job's next event, or how it ended once there are no more.
async fn next(job: &mut Option<Job>) -> Next {
    let Some(job) = job else {
        return std::future::pending().await;
    };
    match job.events.recv().await {
        Some(event) => Next::Event(event),
        None => Next::End(
            (&mut job.handle)
                .await
                .unwrap_or_else(|e| JobEnd::Failed(format!("the daemon failed: {e}"))),
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::over_limit;
    use crate::tree::{MAX_ENTRIES, Usage};

    #[test]
    fn what_cannot_be_measured_counts_as_over_the_limit() {
        let usage = |bytes, entries| Ok(Usage { bytes, entries });
        assert_eq!(over_limit(&usage(10, MAX_ENTRIES), 10), None);
        assert!(over_limit(&usage(11, 1), 10).is_some());
        assert!(over_limit(&usage(0, MAX_ENTRIES + 1), 10).is_some());
        let unknown = Err(io::Error::from(io::ErrorKind::PermissionDenied));
        assert!(
            over_limit(&unknown, u64::MAX).is_some_and(|t| t.contains("could not be measured"))
        );
    }
}
