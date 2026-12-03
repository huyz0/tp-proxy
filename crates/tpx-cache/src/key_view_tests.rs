use super::*;

fn set(names: &[&str]) -> KeyHeaders {
    KeyHeaders::new(names.iter().copied()).unwrap()
}

/// P19-AC4: a set learned after a thread took its copy is seen by that
/// thread's next read, and by another thread's.
#[test]
fn p19_ac4_a_new_key_set_reaches_every_thread_copy() {
    let shared = Arc::new(SharedKeySets::default());
    assert_eq!(shared.with(|s| s.sets().len()), 0);
    assert_eq!(shared.remember(&set(&["x-tenant"])), Remembered::Added);
    assert_eq!(shared.with(|s| s.sets().len()), 1);
    let other = Arc::clone(&shared);
    std::thread::spawn(move || {
        assert_eq!(other.with(|s| s.sets().len()), 1);
        assert_eq!(other.remember(&set(&["x-api-key"])), Remembered::Added);
    })
    .join()
    .unwrap();
    assert_eq!(shared.with(|s| s.union().len()), 2);
    assert_eq!(shared.remember(&set(&["x-tenant"])), Remembered::Known);
}

/// Two caches on one thread never see each other's sets through the
/// thread's single copy.
#[test]
fn p19_ac4_two_caches_on_one_thread_keep_their_own_sets() {
    let (a, b) = (SharedKeySets::default(), SharedKeySets::default());
    a.remember(&set(&["x-tenant"]));
    assert_eq!(a.with(|s| s.sets().len()), 1);
    assert_eq!(b.with(|s| s.sets().len()), 0);
    assert_eq!(a.with(|s| s.sets().len()), 1);
}

/// A read inside a read (never done today) takes the lock, not a panic.
#[test]
fn a_nested_read_falls_back_to_the_lock() {
    let a = SharedKeySets::default();
    a.remember(&set(&["x-tenant"]));
    let n = a.with(|outer| outer.sets().len() + a.with(|inner| inner.sets().len()));
    assert_eq!(n, 2);
}

/// Past the bound a set is refused and nothing changes.
#[test]
fn a_full_list_is_not_republished() {
    let a = SharedKeySets::default();
    for i in 0..crate::fingerprint::MAX_KEY_SETS {
        assert_eq!(a.remember(&set(&[&format!("h{i}")])), Remembered::Added);
    }
    let v = a.version.load(Ordering::Relaxed);
    assert_eq!(a.remember(&set(&["one-more"])), Remembered::Full);
    assert_eq!(a.version.load(Ordering::Relaxed), v);
}
