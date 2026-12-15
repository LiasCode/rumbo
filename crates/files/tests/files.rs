//! Changing a file that others read and change, too.

use std::fs;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

#[test]
fn a_directory_is_had_by_one_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let held = rumbo_files::hold(dir.path()).unwrap();

    let (tell, told) = mpsc::channel();
    let path = dir.path().to_path_buf();

    let waiting = thread::spawn(move || {
        let _held = rumbo_files::hold(&path).unwrap();

        tell.send(()).unwrap();
    });

    assert!(told.recv_timeout(Duration::from_millis(100)).is_err());

    drop(held);

    told.recv_timeout(Duration::from_secs(5)).unwrap();
    waiting.join().unwrap();
}

#[test]
fn a_file_is_replaced_and_leaves_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("kept");

    rumbo_files::replace(&path, b"one").unwrap();
    rumbo_files::replace(&path, b"two").unwrap();

    assert_eq!(fs::read_to_string(&path).unwrap(), "two");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn who_may_read_a_file_stays_as_it_was() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("kept");
    let mode = || fs::metadata(&path).unwrap().permissions().mode() & 0o777;

    rumbo_files::replace(&path, b"one").unwrap();

    assert_eq!(mode(), 0o600);

    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    rumbo_files::replace(&path, b"two").unwrap();

    assert_eq!(mode(), 0o644);
}
