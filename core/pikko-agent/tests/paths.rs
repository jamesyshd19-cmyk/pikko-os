use std::ffi::OsString;
use std::path::PathBuf;

use pikko_agent::paths::{SocketPathError, default_socket_from};
use pikko_agent::platform::Platform;

fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
    move |k| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| OsString::from(*v))
}

#[test]
fn mac_uses_the_private_per_user_temp_folder() {
    let got = default_socket_from(Platform::Mac, &env(&[("TMPDIR", "/var/folders/ab/cd/T/"), ("HOME", "/Users/me")]));
    assert_eq!(got.unwrap(), PathBuf::from("/var/folders/ab/cd/T/pikko/agentd.sock"));
}

#[test]
fn mac_falls_back_to_library_caches_when_tmpdir_is_missing_or_too_long() {
    let want = PathBuf::from("/Users/me/Library/Caches/pikko/agentd.sock");
    let got = default_socket_from(Platform::Mac, &env(&[("HOME", "/Users/me")]));
    assert_eq!(got.unwrap(), want);
    let long = format!("/var/folders/{}/T", "x".repeat(100));
    let got = default_socket_from(Platform::Mac, &env(&[("TMPDIR", &long), ("HOME", "/Users/me")]));
    assert_eq!(got.unwrap(), want);
}

#[test]
fn mac_gives_a_plain_error_when_even_the_fallback_is_too_long() {
    let home = format!("/Users/{}", "y".repeat(100));
    let err = default_socket_from(Platform::Mac, &env(&[("HOME", &home)])).unwrap_err();
    assert_eq!(err, SocketPathError::TooLong);
    assert!(err.to_string().contains("too long"));
    // No HOME and no TMPDIR: nowhere to put it.
    assert_eq!(default_socket_from(Platform::Mac, &env(&[])).unwrap_err(), SocketPathError::NotFound);
}

#[test]
fn linux_is_unchanged() {
    let got = default_socket_from(Platform::Linux, &env(&[("XDG_RUNTIME_DIR", "/run/user/1000"), ("TMPDIR", "/tmp")]));
    assert_eq!(got.unwrap(), PathBuf::from("/run/user/1000/pikko/agentd.sock"));
    assert_eq!(default_socket_from(Platform::Linux, &env(&[("TMPDIR", "/tmp")])).unwrap_err(), SocketPathError::NotFound);
}

#[cfg(target_os = "macos")]
#[test]
fn keychain_round_trip_on_a_throwaway_account() {
    use pikko_agent::secrets::{MacKeychainStore, SecretStore};
    let account = format!("pikko-test-{}", uuid::Uuid::new_v4());
    let store = MacKeychainStore;
    // Always remove the test item, even if an assertion fails.
    struct Cleanup<'a>(&'a str);
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            MacKeychainStore::delete(self.0);
        }
    }
    let _cleanup = Cleanup(&account);
    assert_eq!(store.get(&account), None);
    store.set(&account, "first").unwrap();
    assert_eq!(store.get(&account).as_deref(), Some("first"));
    store.set(&account, "second").unwrap();
    assert_eq!(store.get(&account).as_deref(), Some("second"));
    MacKeychainStore::delete(&account);
    assert_eq!(store.get(&account), None);
}
