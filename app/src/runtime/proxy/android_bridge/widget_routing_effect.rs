//! Ordering of the settled-widget notification after the existing routing authority.

use std::future::Future;

use polaris_config_engine::user_config::ProxyMode;

/// The caller supplies the existing routing operation and quick-control refresh.
pub(super) async fn settle_widget_routing<Apply>(
    requested: ProxyMode,
    apply: impl FnOnce(ProxyMode) -> Apply,
    refresh: impl FnOnce(Option<ProxyMode>),
) where
    Apply: Future<Output = bool>,
{
    let _saved = apply(requested).await;
    refresh(Some(requested));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::future::{poll_fn, ready};
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    #[test]
    fn settles_all_original_modes_exactly_once_even_when_not_saved() {
        for mode in [ProxyMode::Global, ProxyMode::Smart, ProxyMode::Direct] {
            for saved in [true, false] {
                let trace = RefCell::new(Vec::new());
                let mut future = pin!(settle_widget_routing(
                    mode,
                    |requested| {
                        trace.borrow_mut().push(("apply", Some(requested)));
                        ready(saved)
                    },
                    |settled| trace.borrow_mut().push(("refresh", settled)),
                ));
                let mut cx = Context::from_waker(Waker::noop());
                assert_eq!(future.as_mut().poll(&mut cx), Poll::Ready(()));
                assert_eq!(
                    *trace.borrow(),
                    [("apply", Some(mode)), ("refresh", Some(mode))]
                );
            }
        }
    }

    #[test]
    fn does_not_refresh_while_original_write_is_pending() {
        let authorized_write_done = Cell::new(false);
        let refreshed = Cell::new(None);
        let mut future = pin!(settle_widget_routing(
            ProxyMode::Smart,
            |_| poll_fn(|_| {
                if authorized_write_done.get() {
                    Poll::Ready(false)
                } else {
                    Poll::Pending
                }
            }),
            |settled| refreshed.set(settled),
        ));
        let mut cx = Context::from_waker(Waker::noop());
        assert_eq!(future.as_mut().poll(&mut cx), Poll::Pending);
        assert_eq!(refreshed.get(), None);
        authorized_write_done.set(true);
        assert_eq!(future.as_mut().poll(&mut cx), Poll::Ready(()));
        assert_eq!(refreshed.get(), Some(ProxyMode::Smart));
    }
}
