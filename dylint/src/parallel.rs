use std::{panic, thread};

/// Applies `f` to every item, each on its own thread, and returns the results in the items' order.
///
/// A panic on any thread resumes on the caller's thread.
pub fn map<T: Sync, U: Send>(items: &[T], f: impl Fn(&T) -> U + Sync) -> Vec<U> {
    thread::scope(|scope| {
        let handles = items
            .iter()
            .map(|item| scope.spawn(|| f(item)))
            .collect::<Vec<_>>();
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|payload| panic::resume_unwind(payload))
            })
            .collect()
    })
}
