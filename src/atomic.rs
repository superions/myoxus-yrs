//! `atomic` module is a home for [AtomicRef] cell-like struct, used to perform thread-safe
//! operations using `arc_swap::ArcSwapOption`.

use arc_swap::ArcSwapOption;
use std::fmt::Formatter;
use std::sync::Arc;

/// Atomic reference holding a value, that's supposed to be shared - potentially between multiple
/// threads. Internally this value is hidden behind [Arc] reference, which is returned during
/// [AtomicRef::get] method. This cell doesn't allow to return &mut references to stored object.
/// Instead updates can be performed as lock-free operation mutating function
/// passed over during [AtomicRef::update] call.
///
/// Example:
/// ```rust
/// #[allow(deprecated)]
/// use yrs::atomic::AtomicRef;
///
/// #[allow(deprecated)]
/// let atom = AtomicRef::new(vec!["John"]);
/// atom.update(|users| {
///     let mut users_copy = users.cloned().unwrap_or_else(Vec::default);
///     users_copy.push("Susan");
///     users_copy
/// });
/// let users = atom.get(); // John, Susan
/// ```
/// **Important note**: since [AtomicRef::update] may call provided function multiple times (in
/// scenarios, when another thread intercepted update with its own update call), provided function
/// should be idempotent and preferably quick to execute.
#[deprecated(note = "Use `arc_swap::ArcSwapOption` instead")]
#[repr(transparent)]
pub struct AtomicRef<T>(ArcSwapOption<T>);

#[allow(deprecated)]
impl<T> AtomicRef<T> {
    /// Creates a new instance of [AtomicRef]. This call boxes provided `value` and allocates it
    /// on a heap.
    pub fn new(value: T) -> Self {
        AtomicRef(ArcSwapOption::from_pointee(value))
    }

    /// Returns a reference to current state hold by the [AtomicRef]. Keep in mind that after
    /// acquiring it, it may not present the current view of the state, but instead be changed by
    /// the concurrent [AtomicRef::update] call.
    pub fn get(&self) -> Option<Arc<T>> {
        self.0.load_full()
    }

    /// Atomically replaces currently stored value with a new one, returning the last stored value.
    pub fn swap(&self, value: T) -> Option<Arc<T>> {
        self.0.swap(Some(Arc::new(value)))
    }

    /// Atomically replaces currently stored value with a null, returning the last stored value.
    pub fn take(&self) -> Option<Arc<T>> {
        self.0.swap(None)
    }

    /// Updates stored value in place using provided function `f`, which takes read-only reference
    /// to the most recently known state and producing new state in the result.
    ///
    /// **Important note**: since [AtomicRef::update] may call provided function multiple times (in
    /// scenarios, when another thread intercepted update with its own update call), provided
    /// function should be idempotent and preferably quick to execute.
    pub fn update<F>(&self, f: F)
    where
        F: Fn(Option<&T>) -> T,
    {
        self.0
            .rcu(|old| Some(Arc::new(f(old.as_deref()))));
    }
}

#[allow(deprecated)]
impl<T: Copy> AtomicRef<T> {
    /// Returns a current state copy hold by the [AtomicRef]. Keep in mind that after
    /// acquiring it, it may not present the current view of the state, but instead be changed by
    /// the concurrent [AtomicRef::update] call.
    pub fn get_owned(&self) -> Option<T> {
        self.0.load().as_deref().copied()
    }
}

#[allow(deprecated)]
impl<T> PartialEq for AtomicRef<T>
where
    T: PartialEq,
{
    fn eq(&self, other: &Self) -> bool {
        let a = self.0.load();
        let b = other.0.load();
        match (a.as_deref(), b.as_deref()) {
            (Some(x), Some(y)) => std::ptr::eq(x, y) || x == y,
            (None, None) => true,
            _ => false,
        }
    }
}

#[allow(deprecated)]
impl<T> Eq for AtomicRef<T> where T: Eq {}

#[allow(deprecated)]
impl<T: std::fmt::Debug> std::fmt::Debug for AtomicRef<T> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let value = self.get();
        write!(f, "AtomicRef({:?})", value.as_deref())
    }
}

#[allow(deprecated)]
impl<T> Default for AtomicRef<T> {
    fn default() -> Self {
        AtomicRef(ArcSwapOption::empty())
    }
}

#[cfg(test)]
#[allow(deprecated)]
mod test {
    use crate::atomic::AtomicRef;
    use std::sync::Arc;

    #[test]
    fn init_get() {
        let atom = AtomicRef::new(1);
        let value = atom.get();
        assert_eq!(value.as_deref().cloned(), Some(1));
        assert_eq!(atom.get_owned(), Some(1));
        assert_eq!(atom.take().as_deref().cloned(), Some(1));
        assert_eq!(atom.get(), None);
        assert_eq!(atom.swap(2), None);
        assert_eq!(atom.get_owned(), Some(2));
    }

    #[test]
    fn update() {
        let atom = AtomicRef::new(vec!["John"]);
        let old_users = atom.get().unwrap();
        let actual: &[&str] = &old_users;
        assert_eq!(actual, &["John"]);

        atom.update(|users| {
            let mut users_copy = users.cloned().unwrap_or_else(Vec::default);
            users_copy.push("Susan");
            users_copy
        });

        // after update new Arc ptr data returns updated content
        let new_users = atom.get().unwrap();
        let actual: &[&str] = &new_users;
        assert_eq!(actual, &["John", "Susan"]);

        // old Arc ptr data is unchanged
        let actual: &[&str] = &old_users;
        assert_eq!(actual, &["John"]);
    }

    #[test]
    fn concurrent_updates_stress() {
        let atom = Arc::new(AtomicRef::new(0usize));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let a = atom.clone();
            handles.push(std::thread::spawn(move || {
                for _ in 0..50 {
                    a.update(|v| v.copied().unwrap_or(0) + 1);
                    let _ = a.get();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(atom.get_owned(), Some(200));
    }
}
