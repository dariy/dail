//! Effect executor: turns one `Effect` into the `Event`s that report its result.

use std::time::Duration;

use app_core::{Effect, Event};

use crate::SyncError;
use crate::backend::Backend;
use crate::clock::Clock;

/// The reason of an effect that panicked; the panic's own text goes to the log only.
pub const PANICKED: &str = "dail hit an internal error; the log has the details";

/// A panic payload's text, when it has one.
pub fn panic_text(payload: &(dyn std::any::Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("(no message)")
}

/// Runs one effect. Never fails: a failed effect becomes its failure event
/// (`Effect::failure_event`), so that failures surface in state.
pub async fn run_effect(backend: &dyn Backend, clock: &dyn Clock, effect: Effect) -> Vec<Event> {
    match effect {
        Effect::ScheduleTick { at_ms } => {
            let delay = at_ms.saturating_sub(clock.now_ms());
            if let Ok(delay) = u64::try_from(delay) {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            vec![Event::Tick {
                now_ms: clock.now_ms(),
            }]
        }
        effect => {
            let run = backend.execute(effect.clone());
            report(&effect, catch(effect.name(), run).await)
        }
    }
}

/// Runs `effect` on its account's connection for the user ([`Backend::execute_beside`],
/// FLOW-18), as [`run_effect`] does; `Err(effect)`: the backend could not open that
/// connection, and the effect is to run on the shared one.
pub async fn run_beside(backend: &dyn Backend, effect: Effect) -> Result<Vec<Event>, Box<Effect>> {
    let name = effect.name();
    let run = std::panic::AssertUnwindSafe(backend.execute_beside(effect.clone()));
    let result = match futures_util::FutureExt::catch_unwind(run).await {
        Ok(Err(declined)) => return Err(declined),
        Ok(Ok(result)) => result,
        Err(panic) => Err(panicked(name, panic.as_ref())),
    };
    Ok(report(&effect, result))
}

/// Awaits a backend's run of the effect `name`; a panic in it becomes the effect's failure.
async fn catch(
    name: &'static str,
    run: crate::backend::BoxFuture<'_, Result<Vec<Event>, SyncError>>,
) -> Result<Vec<Event>, SyncError> {
    // A panic in a backend is this effect's failure, not its lane's end (STORE-4): the
    // worker keeps running and the engine hears about it like any other failure.
    match futures_util::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(run)).await {
        Ok(result) => result,
        Err(panic) => Err(panicked(name, panic.as_ref())),
    }
}

fn panicked(name: &'static str, panic: &(dyn std::any::Any + Send)) -> SyncError {
    tracing::error!(effect = name, panic = %panic_text(panic), "effect panicked");
    SyncError::Effect {
        effect: name,
        reason: PANICKED.to_owned(),
    }
}

/// The events of a run of `effect`: its own, or its failure event.
fn report(effect: &Effect, result: Result<Vec<Event>, SyncError>) -> Vec<Event> {
    match result {
        Ok(events) => events,
        Err(err) => {
            tracing::warn!(effect = effect.name(), error = %err, "effect failed");
            vec![effect.failure_event(err.to_string())]
        }
    }
}
