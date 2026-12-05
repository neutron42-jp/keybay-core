use std::sync::{Arc, Mutex};
use tracing::debug;

type CleanupFn = Box<dyn FnOnce() + Send>;

struct EffectEntry {
    label: String,
    cleanup: CleanupFn,
}

/// Cordis-inspired reversible side-effect registry.
/// All resources, watchers, and runtime handles registered during a plugin
/// generation are pushed onto this stack and unwound in reverse (LIFO) order
/// during hot-reload or teardown.
#[derive(Default)]
pub struct EffectRegistry {
    entries: Mutex<Vec<EffectEntry>>,
}

impl EffectRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push<F>(&self, label: impl Into<String>, cleanup: F)
    where
        F: FnOnce() + Send + 'static,
    {
        let mut guard = self.entries.lock().expect("effect registry mutex poisoned");
        guard.push(EffectEntry {
            label: label.into(),
            cleanup: Box::new(cleanup),
        });
    }

    pub fn len(&self) -> usize {
        self.entries
            .lock()
            .expect("effect registry mutex poisoned")
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Roll back all registered effects in reverse registration order.
    pub fn rollback(&self) {
        let drained: Vec<EffectEntry> = {
            let mut guard = self.entries.lock().expect("effect registry mutex poisoned");
            guard.drain(..).collect()
        };
        for entry in drained.into_iter().rev() {
            debug!(effect = %entry.label, "rolling back effect");
            (entry.cleanup)();
        }
    }
}

impl Drop for EffectRegistry {
    fn drop(&mut self) {
        self.rollback();
    }
}

/// Scoped handle passed to plugins / loaders to register reversible cleanups.
#[derive(Clone)]
pub struct EffectScope {
    registry: Arc<EffectRegistry>,
}

impl EffectScope {
    pub fn new(registry: Arc<EffectRegistry>) -> Self {
        Self { registry }
    }

    pub fn effect<F>(&self, label: impl Into<String>, cleanup: F)
    where
        F: FnOnce() + Send + 'static,
    {
        self.registry.push(label, cleanup);
    }
}
