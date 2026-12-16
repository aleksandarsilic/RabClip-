//! Carry download recovery notices from blocking providers to task progress.
//!
//! The provider runs on a blocking thread. It reports recovery through a
//! thread-local sender; the async task that drives it forwards those notices to
//! the task's progress callback. The listener belongs to one operation only, so
//! concurrent downloads never see each other's notices.

use std::cell::RefCell;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use tokio::sync::mpsc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadRecovery {
    Connection,
    Audio,
    FullVideo,
    Backup,
    AnotherBackup,
}

impl DownloadRecovery {
    pub fn message(self) -> &'static str {
        match self {
            DownloadRecovery::Connection => "Retrying video download with another connection...",
            DownloadRecovery::Audio => "Recovering video audio...",
            DownloadRecovery::FullVideo => "Recovering the full video download...",
            DownloadRecovery::Backup => "Using a backup video download option...",
            DownloadRecovery::AnotherBackup => "Trying another video download recovery option...",
        }
    }
}

pub type BoxFuture = Pin<Box<dyn Future<Output = ()> + Send>>;
pub type ProgressCallback = Arc<dyn Fn(i32, String, String) -> BoxFuture + Send + Sync>;

thread_local! {
    static LISTENER: RefCell<Option<mpsc::UnboundedSender<DownloadRecovery>>> =
        const { RefCell::new(None) };
}

/// Report a recovery step from a blocking provider. A no-op outside
/// [`run_download_in_thread`].
pub fn report_download_recovery(recovery: DownloadRecovery) {
    let _ = LISTENER.try_with(|slot| {
        if let Some(sender) = slot.borrow().as_ref() {
            let _ = sender.send(recovery);
        }
    });
}

struct ListenerGuard;

impl Drop for ListenerGuard {
    fn drop(&mut self) {
        let _ = LISTENER.try_with(|slot| {
            *slot.borrow_mut() = None;
        });
    }
}

/// Run a blocking download and persist its recovery notices while it works.
///
/// Without a progress callback this is just [`tokio::task::spawn_blocking`].
pub async fn run_download_in_thread<T, F>(
    func: F,
    progress_callback: Option<ProgressCallback>,
    progress: i32,
) -> Result<T, tokio::task::JoinError>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let Some(callback) = progress_callback else {
        return tokio::task::spawn_blocking(func).await;
    };

    let (sender, mut receiver) = mpsc::unbounded_channel::<DownloadRecovery>();
    let thread_sender = sender.clone();
    drop(sender);

    let operation = tokio::task::spawn_blocking(move || {
        let _ = LISTENER.try_with(|slot| {
            *slot.borrow_mut() = Some(thread_sender);
        });
        let guard = ListenerGuard;
        let result = func();
        drop(guard);
        result
    });
    tokio::pin!(operation);

    let mut previous: Option<DownloadRecovery> = None;
    loop {
        tokio::select! {
            maybe = receiver.recv() => {
                match maybe {
                    Some(recovery) => {
                        if previous != Some(recovery) {
                            callback(
                                progress,
                                recovery.message().to_string(),
                                "processing".to_string(),
                            )
                            .await;
                            previous = Some(recovery);
                        }
                    }
                    None => break,
                }
            }
            result = &mut operation => {
                // The download may have finished while notices were still
                // queued; forward them before returning.
                while let Ok(recovery) = receiver.try_recv() {
                    if previous != Some(recovery) {
                        callback(
                            progress,
                            recovery.message().to_string(),
                            "processing".to_string(),
                        )
                        .await;
                        previous = Some(recovery);
                    }
                }
                return result;
            }
        }
    }

    operation.await
}

#[cfg(test)]
mod tests {
    use std::sync::{mpsc::channel, Mutex};
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn reports_recovery_while_download_is_blocked() {
        let (release_tx, release_rx) = channel::<()>();
        let release_tx = Arc::new(Mutex::new(Some(release_tx)));
        let updates = Arc::new(Mutex::new(Vec::<(i32, String, String)>::new()));

        let callback_updates = updates.clone();
        let callback_release = release_tx.clone();
        let callback: ProgressCallback = Arc::new(move |percent, message, status| {
            callback_updates
                .lock()
                .unwrap()
                .push((percent, message, status));
            if let Some(sender) = callback_release.lock().unwrap().take() {
                let _ = sender.send(());
            }
            Box::pin(async {})
        });

        let result = run_download_in_thread(
            move || {
                report_download_recovery(DownloadRecovery::Backup);
                release_rx
                    .recv_timeout(Duration::from_secs(3))
                    .expect("recovery notice must arrive before the download completes");
                "video.mp4"
            },
            Some(callback),
            65,
        )
        .await
        .unwrap();

        assert_eq!(result, "video.mp4");
        assert_eq!(
            *updates.lock().unwrap(),
            vec![(
                65,
                DownloadRecovery::Backup.message().to_string(),
                "processing".to_string()
            )]
        );
    }

    #[tokio::test]
    async fn coalesces_duplicates_and_flushes_before_a_failure() {
        let updates = Arc::new(Mutex::new(Vec::<String>::new()));
        let callback_updates = updates.clone();
        let callback: ProgressCallback = Arc::new(move |_, message, _| {
            callback_updates.lock().unwrap().push(message);
            Box::pin(async {})
        });

        let result = run_download_in_thread(
            || {
                report_download_recovery(DownloadRecovery::Backup);
                report_download_recovery(DownloadRecovery::Backup);
                report_download_recovery(DownloadRecovery::AnotherBackup);
                panic!("download failed");
            },
            Some(callback),
            10,
        )
        .await;

        let error = result.unwrap_err();
        assert!(error.is_panic());
        assert_eq!(
            *updates.lock().unwrap(),
            vec![
                DownloadRecovery::Backup.message().to_string(),
                DownloadRecovery::AnotherBackup.message().to_string()
            ]
        );
    }

    #[tokio::test]
    async fn reports_are_a_no_op_without_a_callback() {
        // Outside an operation, reporting does nothing and does not panic.
        report_download_recovery(DownloadRecovery::Audio);
        let result = run_download_in_thread(|| 42, None, 10).await.unwrap();
        assert_eq!(result, 42);
    }

    #[tokio::test]
    async fn concurrent_downloads_keep_notices_separate() {
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let first = Arc::new(Mutex::new(Vec::<String>::new()));
        let second = Arc::new(Mutex::new(Vec::<String>::new()));

        let first_updates = first.clone();
        let first_callback: ProgressCallback = Arc::new(move |_, message, _| {
            first_updates.lock().unwrap().push(message);
            Box::pin(async {})
        });
        let second_updates = second.clone();
        let second_callback: ProgressCallback = Arc::new(move |_, message, _| {
            second_updates.lock().unwrap().push(message);
            Box::pin(async {})
        });

        let barrier_a = barrier.clone();
        let a = run_download_in_thread(
            move || {
                barrier_a.wait();
                report_download_recovery(DownloadRecovery::Audio);
            },
            Some(first_callback),
            10,
        );
        let barrier_b = barrier.clone();
        let b = run_download_in_thread(
            move || {
                barrier_b.wait();
                report_download_recovery(DownloadRecovery::Backup);
            },
            Some(second_callback),
            10,
        );

        let (a, b) = tokio::join!(a, b);
        a.unwrap();
        b.unwrap();
        assert_eq!(
            *first.lock().unwrap(),
            vec![DownloadRecovery::Audio.message().to_string()]
        );
        assert_eq!(
            *second.lock().unwrap(),
            vec![DownloadRecovery::Backup.message().to_string()]
        );
    }
}
