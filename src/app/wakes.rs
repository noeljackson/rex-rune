//! One thread wakes the UI for every terminal pane. Each pane's worker signals its own one-slot
//! wake channel (`Connection::wake`) when it stores a frame; this thread waits on all of them at
//! once and asks the UI to refresh the pane that signalled. It replaces a thread per pane, which
//! at a working day's 20 or 30 panes was that many threads doing nothing but wait.
use super::workspace::{HostId, Workspace};
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Key = (HostId, String);

/// The panes the wake thread listens to. `add` registers one; a pane whose worker is gone
/// (its channel disconnected) is dropped by the thread itself.
#[derive(Clone)]
pub(super) struct TerminalWakes {
    inner: Arc<Mutex<Inner>>,
    /// Wakes the thread when a pane is added, so it starts waiting on the new channel at once.
    changed: flume::Sender<()>,
}

#[derive(Default)]
struct Inner {
    panes: Vec<(Key, flume::Receiver<()>)>,
}

impl TerminalWakes {
    pub(super) fn start(handle: rune::AppHandle<Workspace>) -> Self {
        let inner = Arc::new(Mutex::new(Inner::default()));
        let (changed, changes) = flume::unbounded();
        let shared = inner.clone();
        let _ = std::thread::Builder::new()
            .name("rex-terminal-wakes".into())
            .spawn(move || {
                run(shared, changes, |key| {
                    // A pane not on screen copies its frame and changes nothing the view draws: the
                    // window rebuilds only for a pane it shows (`refresh_terminal` says which).
                    handle.update_if(move |s, _| s.refresh_terminal(&key));
                })
            });
        Self { inner, changed }
    }

    pub(super) fn add(&self, key: Key, wake: flume::Receiver<()>) {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .panes
            .push((key, wake));
        let _ = self.changed.try_send(());
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.inner.lock().unwrap().panes.len()
    }
}

enum Woke {
    Pane(usize),
    Gone(usize),
    Changed,
}

/// Waits on every pane's channel and the change signal; calls `wake` with the key of a pane that
/// signalled. Ends when the `TerminalWakes` that started it is gone.
fn run(inner: Arc<Mutex<Inner>>, changes: flume::Receiver<()>, wake: impl Fn(Key)) {
    loop {
        // A snapshot of the channels: the lock isn't held while waiting.
        let panes: Vec<(Key, flume::Receiver<()>)> = inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .panes
            .clone();
        let mut select = flume::Selector::new().recv(&changes, |r| match r {
            Ok(()) => Woke::Changed,
            Err(_) => Woke::Gone(usize::MAX),
        });
        for (i, (_, rx)) in panes.iter().enumerate() {
            select = select.recv(rx, move |r| {
                if r.is_ok() {
                    Woke::Pane(i)
                } else {
                    Woke::Gone(i)
                }
            });
        }
        // A bound on the wait, so a change signal lost to a race is picked up at the latest
        // then; nothing else depends on it.
        match select.wait_timeout(Duration::from_secs(5)) {
            Ok(Woke::Pane(i)) => wake(panes[i].0.clone()),
            Ok(Woke::Gone(usize::MAX)) => return,
            Ok(Woke::Gone(i)) => {
                let key = &panes[i].0;
                inner
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .panes
                    .retain(|(k, rx)| k != key || !rx.is_disconnected());
            }
            Ok(Woke::Changed) | Err(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: u64, block: &str) -> Key {
        (HostId(n), block.to_owned())
    }

    #[test]
    fn one_thread_wakes_each_pane_and_drops_finished_ones() {
        let inner = Arc::new(Mutex::new(Inner::default()));
        let (changed, changes) = flume::unbounded();
        let (woke_tx, woke) = flume::unbounded();
        let shared = inner.clone();
        let thread =
            std::thread::spawn(move || run(shared, changes, move |k| woke_tx.send(k).unwrap()));
        let wakes = TerminalWakes {
            inner: inner.clone(),
            changed,
        };
        let (a_tx, a_rx) = flume::bounded(1);
        let (b_tx, b_rx) = flume::bounded(1);
        wakes.add(key(1, "a"), a_rx);
        wakes.add(key(1, "b"), b_rx);
        b_tx.send(()).unwrap();
        assert_eq!(
            woke.recv_timeout(Duration::from_secs(2)).unwrap(),
            key(1, "b")
        );
        a_tx.send(()).unwrap();
        assert_eq!(
            woke.recv_timeout(Duration::from_secs(2)).unwrap(),
            key(1, "a")
        );
        // A pane added while the thread waits is heard at once.
        let (c_tx, c_rx) = flume::bounded(1);
        wakes.add(key(2, "c"), c_rx);
        c_tx.send(()).unwrap();
        assert_eq!(
            woke.recv_timeout(Duration::from_secs(2)).unwrap(),
            key(2, "c")
        );
        // A pane whose worker ended is dropped.
        drop(a_tx);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while wakes.len() != 2 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(wakes.len(), 2);
        drop(wakes);
        thread.join().unwrap();
    }
}
