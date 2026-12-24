//! Engine handles held in Tauri managed state. The app never touches SQLite
//! directly: every command goes through the [`engine::Library`], the
//! pipeline handle, the watcher, or the player (KTD11).

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use engine::db::{Library, RootId};
use engine::scan::{ScanEvent, Watcher};
use engine::{Pipeline, PipelineHandle, Progress};
use serde::Serialize;
use tauri::ipc::Channel;

/// How often batched scan events are flushed to subscribers.
const FLUSH_INTERVAL: Duration = Duration::from_millis(250);

pub struct AppState {
    pub library: Arc<Library>,
    /// Kept so it can be stopped on exit; the handle is what commands use.
    pub pipeline: Mutex<Option<Pipeline>>,
    pub handle: PipelineHandle,
    pub watcher: Watcher,
    pub player: engine::player::Player,
    /// Where loops dragged at the project's tempo are written.
    pub render_folder: Option<PathBuf>,
    pub subscribers: Arc<Subscribers>,
}

/// Live progress subscribers (one per mounted frontend listener).
#[derive(Default)]
pub struct Subscribers(Mutex<Listeners>);

#[derive(Default)]
struct Listeners {
    channels: Vec<Channel<ProgressEvent>>,
    /// Failures from before the first subscriber: the scan at startup can be
    /// faster than the window, and nothing reports them again.
    unheard: Vec<ScanEventDto>,
}

impl Subscribers {
    pub fn add(&self, channel: Channel<ProgressEvent>) {
        let mut subs = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if !subs.unheard.is_empty() {
            let events = std::mem::take(&mut subs.unheard);
            let _ = channel.send(ProgressEvent::Scan { events });
        }
        subs.channels.push(channel);
    }

    fn broadcast(&self, event: ProgressEvent) {
        let mut subs = self.0.lock().unwrap_or_else(|e| e.into_inner());
        subs.channels.retain(|c| c.send(event.clone()).is_ok());
        if let (true, ProgressEvent::Scan { events }) = (subs.channels.is_empty(), event) {
            let errors = events
                .into_iter()
                .filter(|e| matches!(e, ScanEventDto::Error { .. }));
            subs.unheard.extend(errors);
        }
    }

    /// Shows a failure of background work in the app. Those of a scan are
    /// reported by the engine and must not be passed here again.
    pub fn report_error(&self, message: String) {
        eprintln!("[app] {message}");
        self.broadcast(ProgressEvent::Scan {
            events: vec![ScanEventDto::Error {
                root: None,
                message,
            }],
        });
    }
}

/// One event on the progress channel: either a pipeline progress snapshot or
/// a batch of scanner events.
#[derive(Serialize, Clone, Debug)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ProgressEvent {
    Progress {
        roots: Vec<RootProgressDto>,
        /// Changes when categories were recomputed for the whole library.
        predictions: u64,
    },
    Scan {
        events: Vec<ScanEventDto>,
    },
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RootProgressDto {
    pub root: i64,
    pub waiting: u64,
    pub done: u64,
    pub failed: u64,
    /// Samples waiting for this offline root, and all it holds.
    pub offline_waiting: u64,
    pub offline_total: u64,
}

/// Scanner events as the frontend sees them. Per-file `Observed` and
/// `Missing` events are collapsed into one `Changed` per flush so a 5,000
/// file scan does not send 5,000 IPC messages.
#[derive(Serialize, Clone, Debug)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ScanEventDto {
    #[serde(rename_all = "camelCase")]
    RootReconciled {
        root: i64,
        state: String,
        seen: usize,
        added: usize,
        changed: usize,
        moved: usize,
        missing: usize,
    },
    #[serde(rename_all = "camelCase")]
    RootState { root: i64, state: String },
    #[serde(rename_all = "camelCase")]
    Changed { roots: Vec<i64>, files: usize },
    #[serde(rename_all = "camelCase")]
    Error { root: Option<i64>, message: String },
}

pub fn progress_dto(p: &[engine::progress::RootProgress]) -> Vec<RootProgressDto> {
    p.iter()
        .map(|r| RootProgressDto {
            root: r.root.0,
            waiting: r.waiting,
            done: r.done,
            failed: r.failed,
            offline_waiting: r.offline_waiting,
            offline_total: r.offline_total,
        })
        .collect()
}

impl AppState {
    pub fn new(
        library: Arc<Library>,
        pipeline: Pipeline,
        watcher: Watcher,
        player: engine::player::Player,
        render_folder: Option<PathBuf>,
    ) -> Self {
        Self {
            library,
            handle: pipeline.handle(),
            pipeline: Mutex::new(Some(pipeline)),
            watcher,
            player,
            render_folder,
            subscribers: Arc::default(),
        }
    }

    /// Registers a frontend channel and immediately sends it the current
    /// progress snapshot so a late subscriber is never blank.
    pub fn subscribe(&self, channel: Channel<ProgressEvent>) {
        if let Ok(p) = self.library.analysis_progress() {
            let _ = channel.send(ProgressEvent::Progress {
                roots: progress_dto(&p),
                predictions: self.handle.predictions(),
            });
        }
        self.subscribers.add(channel);
    }

    /// Stops the pipeline (joining its threads) on exit.
    pub fn shutdown(&self) {
        if let Some(p) = self
            .pipeline
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            p.stop();
        }
    }
}

/// Forwards pipeline progress and batched scanner events to every
/// subscriber. Ends when both senders are gone.
pub fn spawn_forwarder(
    subscribers: Arc<Subscribers>,
    progress: Receiver<Progress>,
    scan: Receiver<ScanEvent>,
) {
    thread::Builder::new()
        .name("app-progress-forwarder".into())
        .spawn(move || {
            let mut pending: Vec<ScanEventDto> = Vec::new();
            let mut changed_roots: Vec<RootId> = Vec::new();
            let mut changed_files = 0usize;
            let mut last_flush = Instant::now();
            let mut scan_open = true;
            let mut progress_open = true;
            while scan_open || progress_open {
                if progress_open {
                    match progress.recv_timeout(Duration::from_millis(50)) {
                        Ok(p) => subscribers.broadcast(ProgressEvent::Progress {
                            roots: progress_dto(&p.roots),
                            predictions: p.predictions,
                        }),
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => progress_open = false,
                    }
                } else {
                    thread::sleep(Duration::from_millis(50));
                }
                while scan_open {
                    match scan.try_recv() {
                        Ok(ev) => match ev {
                            ScanEvent::RootReconciled { root, report } => {
                                pending.push(ScanEventDto::RootReconciled {
                                    root: root.0,
                                    state: report.state.as_str().to_string(),
                                    seen: report.seen,
                                    added: report.added,
                                    changed: report.changed,
                                    moved: report.moved,
                                    missing: report.missing,
                                })
                            }
                            ScanEvent::RootState { root, state } => {
                                pending.push(ScanEventDto::RootState {
                                    root: root.0,
                                    state: state.as_str().to_string(),
                                })
                            }
                            ScanEvent::Observed { root, .. } | ScanEvent::Missing { root, .. } => {
                                if !changed_roots.contains(&root) {
                                    changed_roots.push(root);
                                }
                                changed_files += 1;
                            }
                            ScanEvent::Error { root, message } => {
                                pending.push(ScanEventDto::Error {
                                    root: root.map(|r| r.0),
                                    message,
                                })
                            }
                        },
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => scan_open = false,
                    }
                }
                if last_flush.elapsed() >= FLUSH_INTERVAL
                    && (!pending.is_empty() || !changed_roots.is_empty())
                {
                    if !changed_roots.is_empty() {
                        pending.push(ScanEventDto::Changed {
                            roots: changed_roots.drain(..).map(|r| r.0).collect(),
                            files: std::mem::take(&mut changed_files),
                        });
                    }
                    subscribers.broadcast(ProgressEvent::Scan {
                        events: std::mem::take(&mut pending),
                    });
                    last_flush = Instant::now();
                }
            }
        })
        .expect("spawn app-progress-forwarder");
}
