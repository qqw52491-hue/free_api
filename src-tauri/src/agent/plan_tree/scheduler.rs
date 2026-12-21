//! A plan owns one execution window, shared by all its nested groups.
use futures::{stream::FuturesUnordered, StreamExt};
use std::{future::Future, sync::Arc};
use tokio::sync::Semaphore;

pub(crate) const MAX_CONCURRENT_TOOLS: usize = 5;

/// Pull the next branch only when a slot opens. Keep IDs and the result
/// positions independent of completion order, including partial failures.
pub(crate) async fn ordered<I, F, T>(jobs: I) -> Vec<T>
where
    I: IntoIterator<Item = F>,
    F: Future<Output = T>,
{
    async fn indexed<F: Future>(i: usize, job: F) -> (usize, F::Output) {
        (i, job.await)
    }
    let mut active = FuturesUnordered::new();
    let mut results = Vec::new();
    for (i, job) in jobs.into_iter().enumerate() {
        active.push(indexed(i, job));
        if active.len() == MAX_CONCURRENT_TOOLS {
            results.push(active.next().await.expect("nonempty execution window"));
        }
    }
    while let Some(done) = active.next().await {
        results.push(done);
    }
    results.sort_unstable_by_key(|(index, _)| *index);
    results.into_iter().map(|(_, result)| result).collect()
}

pub(crate) fn slots() -> Arc<Semaphore> {
    Arc::new(Semaphore::new(MAX_CONCURRENT_TOOLS))
}

// Dropping a spawn_blocking JoinHandle does not stop its worker. Close the
// admission queue when the outer step is interrupted or its watchdog fires.
pub(crate) struct QueueGuard(pub Arc<Semaphore>);
impl Drop for QueueGuard {
    fn drop(&mut self) {
        self.0.close();
    }
}
