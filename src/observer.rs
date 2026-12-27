use crate::Origin;
use std::collections::HashMap;

#[cfg(feature = "sync")]
mod imp {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard};

    /// Data structure used to handle publish/subscribe callbacks of a specific type.
    pub struct Observer<F> {
        has_subs: AtomicBool,
        callbacks: Mutex<HashMap<Origin, Arc<Mutex<F>>>>,
    }

    impl<F> Observer<F> {
        /// Creates a new [Observer] with no active callbacks.
        pub fn new() -> Self {
            Observer {
                has_subs: AtomicBool::new(false),
                callbacks: Mutex::new(HashMap::new()),
            }
        }

        fn lock_map(&self) -> MutexGuard<'_, HashMap<Origin, Arc<Mutex<F>>>> {
            self.callbacks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        }

        /// Returns `true` if this observer has any active subscribers.
        pub fn has_subscribers(&self) -> bool {
            self.has_subs.load(Ordering::Acquire)
        }

        /// Subscribes a callback under a given key. If a callback with the same key already
        /// exists, it will be replaced. The callback can be removed via [Observer::unsubscribe].
        pub fn subscribe(&self, id: impl Into<Origin>, callback: F) {
            let mut map = self.lock_map();
            map.insert(id.into(), Arc::new(Mutex::new(callback)));
            self.has_subs.store(true, Ordering::Release);
        }

        /// Removes a callback by its key. Returns `true` if the callback was found and removed.
        pub fn unsubscribe(&self, id: &Origin) -> bool {
            let mut map = self.lock_map();
            let removed = map.remove(id).is_some();
            if removed {
                self.has_subs.store(!map.is_empty(), Ordering::Release);
            }
            removed
        }

        /// Calls `each` for every registered callback, giving mutable access to the callback.
        pub fn trigger<E: FnMut(&mut F)>(&self, mut each: E) {
            if !self.has_subscribers() {
                return;
            }
            let entries: Vec<(Origin, Arc<Mutex<F>>)> = {
                let map = self.lock_map();
                map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
            };
            for (key, cell) in entries {
                let still_active = {
                    let map = self.lock_map();
                    map.get(&key)
                        .is_some_and(|current| Arc::ptr_eq(current, &cell))
                };
                if !still_active {
                    continue;
                }
                let mut guard = cell
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                each(&mut *guard);
            }
        }
    }
}

#[cfg(not(feature = "sync"))]
mod imp {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    /// Data structure used to handle publish/subscribe callbacks of a specific type.
    pub struct Observer<F> {
        has_subs: Cell<bool>,
        callbacks: RefCell<HashMap<Origin, Rc<RefCell<F>>>>,
    }

    impl<F> Observer<F> {
        /// Creates a new [Observer] with no active callbacks.
        pub fn new() -> Self {
            Observer {
                has_subs: Cell::new(false),
                callbacks: RefCell::new(HashMap::new()),
            }
        }

        /// Returns `true` if this observer has any active subscribers.
        pub fn has_subscribers(&self) -> bool {
            self.has_subs.get()
        }

        /// Subscribes a callback under a given key. If a callback with the same key already
        /// exists, it will be replaced. The callback can be removed via [Observer::unsubscribe].
        pub fn subscribe(&self, id: impl Into<Origin>, callback: F) {
            let mut map = self.callbacks.borrow_mut();
            map.insert(id.into(), Rc::new(RefCell::new(callback)));
            self.has_subs.set(true);
        }

        /// Removes a callback by its key. Returns `true` if the callback was found and removed.
        pub fn unsubscribe(&self, id: &Origin) -> bool {
            let mut map = self.callbacks.borrow_mut();
            let removed = map.remove(id).is_some();
            if removed {
                self.has_subs.set(!map.is_empty());
            }
            removed
        }

        /// Calls `each` for every registered callback, giving mutable access to the callback.
        pub fn trigger<E: FnMut(&mut F)>(&self, mut each: E) {
            if !self.has_subscribers() {
                return;
            }
            let entries: Vec<(Origin, Rc<RefCell<F>>)> = {
                let map = self.callbacks.borrow();
                map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
            };
            for (key, cell) in entries {
                let still_active = {
                    let map = self.callbacks.borrow();
                    map.get(&key)
                        .is_some_and(|current| Rc::ptr_eq(current, &cell))
                };
                if !still_active {
                    continue;
                }
                let mut guard = cell.borrow_mut();
                each(&mut *guard);
            }
        }
    }
}

pub use imp::Observer;

impl<F> Default for Observer<F> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[allow(clippy::type_complexity)]
mod test {
    use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
    use std::sync::mpsc::channel;
    use std::sync::Arc;

    use crate::observer::Observer;
    use crate::Origin;

    struct Cb(Box<dyn FnMut(&Observer<Cb>) + Send + Sync + 'static>);

    fn trigger(o: &Observer<Cb>) {
        o.trigger(|cb| (cb.0)(o));
    }

    #[test]
    fn subscribe_and_unsubscribe() {
        let o: Observer<Box<dyn FnMut(&u32) + Send + Sync + 'static>> = Observer::new();
        let s1_state = Arc::new(AtomicU32::new(0));
        let s2_state = Arc::new(AtomicU32::new(0));

        let a = s1_state.clone();
        let b = s2_state.clone();
        o.subscribe(
            1usize,
            Box::new(move |&value| {
                a.store(value, Ordering::Release);
            }),
        );
        o.subscribe(
            2usize,
            Box::new(move |&value| {
                b.store(value * 2, Ordering::Release);
            }),
        );

        o.trigger(|fun| fun(&1));
        assert_eq!(s1_state.load(Ordering::Acquire), 1);
        assert_eq!(s2_state.load(Ordering::Acquire), 2);

        o.trigger(|fun| fun(&2));
        assert_eq!(s1_state.load(Ordering::Acquire), 2);
        assert_eq!(s2_state.load(Ordering::Acquire), 4);

        assert!(o.unsubscribe(&Origin::from(1usize)));
        assert!(o.unsubscribe(&Origin::from(2usize)));

        // callbacks were unsubscribed, they are no longer called
        o.trigger(|fun| fun(&3));
        assert_eq!(s1_state.load(Ordering::Acquire), 2);
        assert_eq!(s2_state.load(Ordering::Acquire), 4);
    }

    #[test]
    fn subscribers_predicate() {
        let o: Observer<Box<dyn FnMut(&u32) + Send + Sync + 'static>> = Observer::new();
        assert!(!o.has_subscribers());

        o.subscribe(1usize, Box::new(move |_| {}));
        assert!(o.has_subscribers());

        o.unsubscribe(&Origin::from(1usize));
        assert!(!o.has_subscribers());
    }

    #[test]
    fn subscribe_replaces_previous() {
        let (tx, rx) = std::sync::mpsc::channel();
        let o: Observer<Box<dyn FnMut(u32) + Send + Sync + 'static>> = Observer::new();
        let ta = tx.clone();
        o.subscribe(1, Box::new(move |i| ta.send(10 + i).unwrap()));
        o.trigger(|fun| fun(1));
        assert_eq!(rx.try_recv().unwrap(), 11);

        // override the callback with the same key
        o.subscribe(1, Box::new(move |i| tx.send(100 + i).unwrap()));
        o.trigger(|fun| fun(2));
        assert_eq!(rx.try_recv().unwrap(), 102);
    }

    #[test]
    fn subscribe_during_trigger_replaces_callback() {
        let (tx, rx) = channel();
        let o: Observer<Cb> = Observer::new();
        let tb = tx.clone();
        o.subscribe(
            1usize,
            Cb(Box::new(move |o| {
                tx.send("a").unwrap();
                let tb = tb.clone();
                let replacement = Cb(Box::new(move |_| tb.send("b").unwrap()));
                o.subscribe(1usize, replacement);
            })),
        );

        trigger(&o);
        assert_eq!(rx.try_recv().unwrap(), "a");
        assert!(
            rx.try_recv().is_err(),
            "replacement called within the same trigger"
        );

        trigger(&o);
        assert_eq!(rx.try_recv().unwrap(), "b");
        assert!(rx.try_recv().is_err(), "replaced callback was still called");
    }

    #[test]
    fn unsubscribe_during_trigger() {
        let calls = Arc::new(AtomicU32::new(0));
        let o: Observer<Cb> = Observer::new();
        // each callback unsubscribes the other one
        for (me, other) in [(1usize, 2usize), (2, 1)] {
            let calls = calls.clone();
            o.subscribe(
                me,
                Cb(Box::new(move |o| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    o.unsubscribe(&Origin::from(other));
                })),
            );
        }

        trigger(&o);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "unsubscribed callback was called"
        );
        assert!(o.has_subscribers());
        trigger(&o);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    struct DropCounter(Arc<AtomicI32>);

    impl DropCounter {
        fn new(counter: Arc<AtomicI32>) -> Self {
            counter.fetch_add(1, Ordering::SeqCst);
            DropCounter(counter)
        }
    }

    impl Drop for DropCounter {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn unsubscribe() {
        let counter = Arc::new(AtomicI32::new(0));
        let o: Observer<DropCounter> = Observer::new();
        for i in 0..100 {
            assert_eq!(counter.load(Ordering::SeqCst), 0);

            o.subscribe(i, DropCounter::new(counter.clone()));

            assert_eq!(counter.load(Ordering::SeqCst), 1);

            let unsubscribed = o.unsubscribe(&Origin::from(i));
            assert!(unsubscribed, "unsubscribe failed for {}", i);
            assert_eq!(counter.load(Ordering::SeqCst), 0);
        }
    }

    #[test]
    fn multi_unsubscribe() {
        let counter = Arc::new(AtomicI32::new(0));
        let o: Observer<DropCounter> = Observer::new();
        for i in 0..100 {
            o.subscribe(i, DropCounter::new(counter.clone()));
        }
        assert_eq!(counter.load(Ordering::SeqCst), 100);
        for i in 0..100 {
            assert!(o.unsubscribe(&Origin::from(i)));
        }
        assert_eq!(counter.load(Ordering::SeqCst), 0);
        assert!(!o.has_subscribers());
    }
}
