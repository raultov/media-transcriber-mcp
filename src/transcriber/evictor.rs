//! Frees the loaded Whisper model once the server has been idle.
//!
//! The engine only decides whether its model is idle; this task asks it
//! periodically, on the server's runtime.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{Duration, Instant};

use media_transcriber_core::{Engine, display_name};

/// Longest wait between two idle checks, so a long timeout still frees the
/// model close to when it expires.
const MAX_IDLE_CHECK_INTERVAL: Duration = Duration::from_secs(30);

/// What the evictor needs from the engine; a trait so it is tested without
/// loading a model.
pub trait IdleEvict: Send + 'static {
    fn idle_timeout(&self) -> Option<Duration>;
    /// Frees the model if it has been idle for the timeout, returning its
    /// path.
    fn evict_idle(&mut self, now: Instant) -> Option<PathBuf>;
}

impl IdleEvict for Engine {
    fn idle_timeout(&self) -> Option<Duration> {
        Engine::idle_timeout(self)
    }

    fn evict_idle(&mut self, now: Instant) -> Option<PathBuf> {
        Engine::evict_idle(self, now)
    }
}

/// Interval between idle checks, or `None` when eviction is disabled.
fn check_interval(idle_timeout: Option<Duration>) -> Option<Duration> {
    idle_timeout.map(|t| t.min(MAX_IDLE_CHECK_INTERVAL))
}

/// Starts the background task that frees an idle model.
///
/// Returns `None` when eviction is disabled. The check uses `try_lock`: a
/// tick that lands while a model is loading or decoding finds the engine
/// busy, hence not idle, and is skipped instead of blocking a runtime thread
/// until the decode ends.
pub fn spawn_idle_evictor<T: IdleEvict>(
    engine: Arc<Mutex<T>>,
) -> Option<tokio::task::JoinHandle<()>> {
    let idle_timeout = lock(&engine).idle_timeout();
    let interval = check_interval(idle_timeout)?;
    Some(tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval);
        loop {
            ticker.tick().await;
            let mut guard = match engine.try_lock() {
                Ok(guard) => guard,
                Err(TryLockError::WouldBlock) => continue,
                // Same recovery as `lock`: a panic elsewhere must not stop
                // the model from ever being freed again.
                Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            };
            if let Some(path) = guard.evict_idle(Instant::now()) {
                eprintln!(
                    "Whisper model: unloaded {} after {} s idle",
                    display_name(&path),
                    idle_timeout.unwrap_or_default().as_secs()
                );
            }
        }
    }))
}

/// Locks the engine, recovering from a panic in a previous holder: the
/// engine only keeps the loaded model and when it was last used, which stay
/// consistent whatever a decode did.
pub fn lock<T>(engine: &Mutex<T>) -> MutexGuard<'_, T> {
    engine.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An engine stand-in whose model is idle whenever it is asked.
    struct FakeEngine {
        idle_timeout: Option<Duration>,
        loaded: Option<PathBuf>,
    }

    impl IdleEvict for FakeEngine {
        fn idle_timeout(&self) -> Option<Duration> {
            self.idle_timeout
        }

        fn evict_idle(&mut self, _now: Instant) -> Option<PathBuf> {
            self.loaded.take()
        }
    }

    fn loaded_engine(idle_timeout: Option<Duration>) -> Arc<Mutex<FakeEngine>> {
        Arc::new(Mutex::new(FakeEngine {
            idle_timeout,
            loaded: Some(PathBuf::from("/models/ggml-base.bin")),
        }))
    }

    /// Waits up to 5 s for the evictor to free the model.
    async fn freed(engine: &Mutex<FakeEngine>) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while lock(engine).loaded.is_some() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        lock(engine).loaded.is_none()
    }

    #[test]
    fn test_check_interval_is_capped() {
        assert_eq!(
            check_interval(Some(Duration::from_secs(3600))),
            Some(MAX_IDLE_CHECK_INTERVAL)
        );
        assert_eq!(
            check_interval(Some(Duration::from_secs(5))),
            Some(Duration::from_secs(5))
        );
        assert_eq!(check_interval(None), None);
    }

    #[tokio::test]
    async fn test_idle_evictor_frees_the_model() {
        let engine = loaded_engine(Some(Duration::from_millis(50)));
        let task = spawn_idle_evictor(Arc::clone(&engine)).expect("eviction is enabled");
        let was_freed = freed(&engine).await;
        task.abort();
        assert!(was_freed);
    }

    #[tokio::test]
    async fn test_idle_evictor_never_blocks_the_runtime_on_a_busy_engine() {
        let engine = loaded_engine(Some(Duration::from_millis(10)));
        let task = spawn_idle_evictor(Arc::clone(&engine)).expect("eviction is enabled");
        let busy = Arc::clone(&engine);
        let (held, is_held) = std::sync::mpsc::channel();
        // A decode loads a model and holds the engine across many checks.
        let decode = std::thread::spawn(move || {
            let mut guard = lock(&busy);
            guard.loaded = Some(PathBuf::from("/models/ggml-base.bin"));
            held.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(400));
        });
        is_held.recv().unwrap();

        let started = Instant::now();
        tokio::time::sleep(Duration::from_millis(100)).await;
        // `#[tokio::test]` runs on one thread: an evictor waiting for the
        // lock would have stalled this sleep until the decode ended.
        let stalled = started.elapsed();
        tokio::task::spawn_blocking(move || decode.join())
            .await
            .unwrap()
            .unwrap();
        let was_freed = freed(&engine).await;
        task.abort();
        assert!(stalled < Duration::from_millis(300), "stalled {stalled:?}");
        assert!(was_freed, "the model is freed once the engine is free");
    }

    #[tokio::test]
    async fn test_idle_evictor_survives_a_poisoned_lock() {
        let engine = loaded_engine(Some(Duration::from_millis(50)));
        let poisoner = Arc::clone(&engine);
        let panicked = std::thread::spawn(move || {
            let _guard = poisoner.lock().unwrap();
            panic!("poison the engine lock");
        })
        .join();
        assert!(panicked.is_err());
        assert!(engine.is_poisoned());

        let task = spawn_idle_evictor(Arc::clone(&engine)).expect("eviction is enabled");
        let was_freed = freed(&engine).await;
        task.abort();
        assert!(was_freed);
    }

    #[tokio::test]
    async fn test_idle_evictor_disabled_without_timeout() {
        assert!(spawn_idle_evictor(loaded_engine(None)).is_none());
    }
}
