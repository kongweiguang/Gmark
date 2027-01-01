// @author kongweiguang

use super::*;

fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hasher = FrameContentHasher::new();
    hasher.write(bytes);
    hasher.finish()
}

#[test]
fn frame_content_hasher_is_deterministic_and_sensitive() {
    let sample = b"typst-page-frame-deterministic-check";
    assert_eq!(hash_bytes(sample), hash_bytes(sample));
    assert_ne!(
        hash_bytes(b"typst-page-frame-a"),
        hash_bytes(b"typst-page-frame-b")
    );
    assert_ne!(hash_bytes(&[1]), hash_bytes(&[1, 0]));
    assert_ne!(hash_bytes(&[0]), hash_bytes(&[0, 0]));
    assert_ne!(
        hash_bytes(b"abcdefgh12345678"),
        hash_bytes(b"12345678abcdefgh")
    );
}

#[test]
fn comemo_eviction_state_respects_session_interval_and_global_cooldown() {
    let mut state = ComemoEvictionState::default();
    let t0 = Instant::now();
    let interval = 32;
    let cooldown = Duration::from_secs(30);

    // Compiles below session interval never evict.
    for count in 0..interval {
        assert!(!state.should_evict(count, interval, cooldown, t0));
    }
    // Reaching the interval triggers once.
    assert!(state.should_evict(interval, interval, cooldown, t0));
    // Another tab hitting its interval during cooldown must NOT thrash the global cache.
    assert!(!state.should_evict(interval, interval, cooldown, t0 + Duration::from_secs(5)));
    // Once cooldown elapses, the next interval sweep is allowed.
    assert!(state.should_evict(
        interval * 2,
        interval,
        cooldown,
        t0 + Duration::from_secs(31)
    ));
}
