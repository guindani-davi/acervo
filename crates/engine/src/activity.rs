//! Registro dos downloads feitos pela pasta do Acervo: o que está baixando, o histórico recente e
//! quanto cada programa leu (para medir o que o RetroArch, o Eden e outros puxam da nuvem).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::dto::{ProcessUsage, Transfer, TransferDirection};
use crate::sync::SyncObserver;

/// Quantos downloads terminados ficam no histórico.
const HISTORY: usize = 200;

/// Intervalo mínimo entre avisos de progresso para a interface.
const NOTIFY_EVERY: Duration = Duration::from_millis(500);

/// Nome usado quando o Windows não informa o programa.
pub const UNKNOWN_PROCESS: &str = "(desconhecido)";

#[derive(Default)]
struct State {
    next_id: u64,
    active: HashMap<u64, Transfer>,
    recent: VecDeque<Transfer>,
    processes: HashMap<String, (ProcessUsage, HashSet<String>)>,
    total_bytes: u64,
    last_notify: Option<Instant>,
}

pub struct ActivityLog {
    state: Mutex<State>,
    observer: Arc<dyn SyncObserver>,
}

/// Um download em andamento. Ao terminar, chame [`ActivityLog::finish`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferId(u64);

pub struct NewTransfer<'a> {
    pub direction: TransferDirection,
    pub path: &'a str,
    pub account_id: &'a str,
    pub process: Option<&'a str>,
    pub range: std::ops::Range<u64>,
    pub file_size: u64,
}

impl ActivityLog {
    pub fn new(observer: Arc<dyn SyncObserver>) -> Self {
        Self {
            state: Mutex::new(State::default()),
            observer,
        }
    }

    pub fn start(&self, transfer: NewTransfer<'_>) -> TransferId {
        let id = {
            let mut state = self.state.lock().expect("lock");
            state.next_id += 1;
            let id = state.next_id;
            state.active.insert(
                id,
                Transfer {
                    id,
                    direction: transfer.direction,
                    path: transfer.path.to_owned(),
                    account_id: transfer.account_id.to_owned(),
                    process: transfer.process.map(str::to_owned),
                    start: transfer.range.start,
                    end: transfer.range.end,
                    file_size: transfer.file_size,
                    bytes_done: 0,
                    started_at: now_ms(),
                    finished_at: None,
                    error: None,
                },
            );
            id
        };
        self.observer.activity_changed();
        TransferId(id)
    }

    /// Bytes recebidos até agora neste download.
    pub fn progress(&self, id: TransferId, bytes_done: u64) {
        let notify = {
            let mut state = self.state.lock().expect("lock");
            if let Some(transfer) = state.active.get_mut(&id.0) {
                transfer.bytes_done = bytes_done;
            }
            let due = state
                .last_notify
                .is_none_or(|last| last.elapsed() >= NOTIFY_EVERY);
            if due {
                state.last_notify = Some(Instant::now());
            }
            due
        };
        if notify {
            self.observer.activity_changed();
        }
    }

    pub fn finish(&self, id: TransferId, error: Option<String>) {
        {
            let mut state = self.state.lock().expect("lock");
            let Some(mut transfer) = state.active.remove(&id.0) else {
                return;
            };
            transfer.finished_at = Some(now_ms());
            transfer.error = error;
            if transfer.direction == TransferDirection::Upload {
                // Envios ficam no histórico, mas não entram na conta do que cada programa baixou.
                state.recent.push_front(transfer);
                state.recent.truncate(HISTORY);
                drop(state);
                self.observer.activity_changed();
                return;
            }
            state.total_bytes += transfer.bytes_done;
            let name = transfer
                .process
                .clone()
                .unwrap_or_else(|| UNKNOWN_PROCESS.to_owned());
            let (usage, files) = state.processes.entry(name.clone()).or_insert_with(|| {
                (
                    ProcessUsage {
                        name,
                        bytes: 0,
                        reads: 0,
                        files: 0,
                    },
                    HashSet::new(),
                )
            });
            usage.bytes += transfer.bytes_done;
            usage.reads += 1;
            files.insert(transfer.path.clone());
            usage.files = files.len() as u64;
            state.recent.push_front(transfer);
            state.recent.truncate(HISTORY);
        }
        self.observer.activity_changed();
    }

    pub fn snapshot(&self) -> (Vec<Transfer>, Vec<Transfer>, Vec<ProcessUsage>, u64) {
        let state = self.state.lock().expect("lock");
        let mut active: Vec<Transfer> = state.active.values().cloned().collect();
        active.sort_by_key(|transfer| transfer.id);
        let mut processes: Vec<ProcessUsage> = state
            .processes
            .values()
            .map(|(usage, _)| usage.clone())
            .collect();
        processes.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
        (
            active,
            state.recent.iter().cloned().collect(),
            processes,
            state.total_bytes,
        )
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::NoObserver;

    fn start(log: &ActivityLog, path: &str, process: Option<&str>) -> TransferId {
        log.start(NewTransfer {
            direction: TransferDirection::Download,
            path,
            account_id: "a1",
            process,
            range: 0..100,
            file_size: 1000,
        })
    }

    #[test]
    fn sums_bytes_per_program_and_keeps_history() {
        let log = ActivityLog::new(Arc::new(NoObserver));
        let a = start(&log, "jogos/a.7z", Some("retroarch.exe"));
        let b = start(&log, "jogos/b.7z", Some("retroarch.exe"));
        let c = start(&log, "jogos/a.7z", Some("retroarch.exe"));
        let d = start(&log, "filmes/x.mkv", None);
        for (id, bytes) in [(a, 100), (b, 50), (c, 30), (d, 7)] {
            log.progress(id, bytes);
        }
        log.finish(a, None);
        log.finish(b, None);
        log.finish(c, Some("sem conexão".into()));

        let (active, recent, processes, total) = log.snapshot();
        assert_eq!(active.len(), 1);
        assert_eq!(recent.len(), 3);
        assert_eq!(recent[0].error.as_deref(), Some("sem conexão"));
        assert_eq!(total, 180);
        assert_eq!(processes[0].name, "retroarch.exe");
        assert_eq!(
            (processes[0].bytes, processes[0].reads, processes[0].files),
            (180, 3, 2)
        );

        log.finish(d, None);
        let (_, _, processes, _) = log.snapshot();
        assert_eq!(processes[1].name, UNKNOWN_PROCESS);
    }
}
