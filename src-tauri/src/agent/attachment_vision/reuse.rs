//! Only share completed observations within a live, registered task tree.
//! Neither the original images nor the caller's prompt or local paths enter this map.
use super::*;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

type Owner = (String, String);
type Slots = HashMap<String, Arc<AsyncMutex<Option<String>>>>;
static ACTIVE: LazyLock<Mutex<HashMap<Owner, Slots>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) struct ObservationScope(Owner);

impl ObservationScope {
    pub(crate) fn enter(session: &str, run: &str) -> Self {
        let owner = (session.to_owned(), run.to_owned());
        ACTIVE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(owner.clone(), Slots::new());
        Self(owner)
    }
}

impl Drop for ObservationScope {
    fn drop(&mut self) {
        ACTIVE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

pub(super) async fn acquire(
    session: &str,
    run: &str,
    config: &ModelConfig,
    effort: &str,
    images: &[Value],
    references: &[String],
    interrupt: &mut watch::Receiver<u64>,
) -> Result<Option<OwnedMutexGuard<Option<String>>>, String> {
    let Ok(owner) = crate::agent::child_task::workspace_owner(session, run) else {
        return Ok(None);
    };
    // The filename is the verified byte digest and type. Preserve order and detail:
    // observations for a group cannot be attributed to a subset or a reordered batch.
    let inputs: Vec<_> = references
        .iter()
        .zip(images)
        .map(|(path, image)| {
            (
                Path::new(path).file_name().and_then(|name| name.to_str()),
                &image["image_url"]["detail"],
            )
        })
        .collect();
    let key = format!(
        "{:x}",
        Sha256::digest(
            json!([
                config.model_id,
                config.base_url,
                config.model_name,
                config.provider_capabilities,
                config.temperature,
                config.max_tokens,
                effort,
                inputs
            ])
            .to_string()
        )
    );
    let slot = {
        let mut active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(slots) = active.get_mut(&owner) else {
            return Ok(None);
        };
        slots.entry(key).or_default().clone()
    };
    // Single flight per exact input. A failed or cancelled producer leaves an empty slot.
    tokio::select! {
        biased;
        Ok(()) = interrupt.changed() => Err(llm::STREAM_INTERRUPTED_ERROR.into()),
        guard = slot.lock_owned() => Ok(Some(guard)),
    }
}
