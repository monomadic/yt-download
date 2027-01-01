//! Consumer tests import only the public library API.
use yt_download::{Action, Backend, Download, Manager, State};

#[test]
fn independent_queue_and_coalesced_notifications() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let manager = Manager::open(root.path())?;
    let events = manager.subscribe();
    let id = manager.enqueue(Download::new(
        "https://example.org/watch",
        root.path().join("test.mkv"),
    ))?;
    manager.clone().control(id, Action::Pause)?;
    events.try_recv()?;
    assert!(events.try_recv().is_err());
    manager.spawn(1).join().unwrap()?;
    let reopened = Manager::open(root.path())?;
    assert_eq!(reopened.snapshot()?[0].state, State::Paused);
    reopened.control(id, Action::Resume)?;
    assert_eq!(manager.snapshot()?[0].state, State::Queued);
    assert!(manager.control(id, Action::Retry).is_err());
    manager.control(id, Action::Cancel)?;
    assert_eq!(reopened.snapshot()?[0].state, State::Cancelled);
    let log: Vec<_> = manager.log(id)?.into_iter().map(|l| l.text).collect();
    assert_eq!(log, ["Paused", "Resumed", "Cancelled"]);
    Ok(())
}

#[test]
fn a_paused_download_waits_for_resume() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let manager = Manager::open(root.path())?;
    let mut request = Download::new("https://example.org/watch", root.path().join("test.mkv"));
    request.paused = true;
    let id = manager.enqueue(request)?;
    manager.spawn(1).join().unwrap()?;
    assert_eq!(manager.snapshot()?[0].state, State::Paused);
    manager.control(id, Action::Resume)?;
    assert_eq!(manager.snapshot()?[0].state, State::Queued);
    Ok(())
}

#[test]
fn removing_a_job_keeps_the_movie() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let manager = Manager::open(root.path())?;
    let movie = root.path().join("test.mkv");
    let id = manager.enqueue(Download::new("https://example.org/watch", &movie))?;
    let staged = || {
        std::fs::read_dir(root.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(".yt-download-"))
            .count()
    };
    assert!(manager.remove(id).is_err() && staged() == 1);
    manager.control(id, Action::Cancel)?;
    std::fs::write(&movie, "movie")?;
    manager.remove(id)?;
    assert!(manager.snapshot()?.is_empty() && manager.log(id)?.is_empty());
    assert!(staged() == 0 && movie.is_file());
    let next = manager.enqueue(Download::new(
        "https://example.org/next",
        root.path().join("next.mkv"),
    ))?;
    assert!(next > id, "stale workers must not write to a reused ID");
    Ok(())
}

#[test]
#[ignore = "requires the loopback media server in tests/manager.py"]
fn embedded_held_link_names_itself() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let manager = Manager::open(root.path())?;
    let id = manager.hold(&std::env::var("YT_TEST_URL")?, root.path())?;
    // A held link is left alone until it is settled.
    manager.spawn(1).join().unwrap()?;
    assert!(manager.snapshot()?[0].held);
    let format = Some("bv*[height<=720]+ba/b[height<=720]/bv*+ba/b".into());
    manager.settle(id, format, None, None, true)?;
    manager.spawn(1).join().unwrap()?;
    let job = manager.snapshot()?.remove(0);
    assert_eq!(job.state, State::Done, "{:?}", job.error);
    assert_eq!(job.destination.file_name().unwrap(), "media.mkv");
    assert!(job.destination.is_file());
    Ok(())
}

#[test]
#[ignore = "requires the loopback media server in tests/manager.py"]
fn embedded_native_download() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let manager = Manager::open(root.path())?;
    let events = manager.subscribe();
    let dest = root.path().join("embedded.mkv");
    let mut request = Download::new(std::env::var("YT_TEST_URL")?, &dest);
    request.backend = Backend::Native;
    let id = manager.enqueue(request)?;
    events.try_recv()?;
    let task = manager.spawn(1);
    let mut progress = false;
    while !task.is_finished() {
        if events
            .recv_timeout(std::time::Duration::from_millis(250))
            .is_ok()
        {
            let snapshot = manager.snapshot()?;
            assert_eq!(snapshot[0].id, id);
            progress |= snapshot[0]
                .progress
                .is_some_and(|p| p.bytes > 0 && p.total.is_some());
        }
    }
    task.join().unwrap()?;
    assert!(progress && dest.is_file());
    assert_eq!(manager.snapshot()?[0].state, State::Done);
    Ok(())
}

#[test]
fn clearing_hides_a_job_without_forgetting_it() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let manager = Manager::open(root.path())?;
    let movie = root.path().join("test.mkv");
    let add = || manager.enqueue(Download::new("https://example.org/watch", &movie));
    let old = add()?;
    manager.control(old, Action::Cancel)?;
    manager.clear(&[old])?;
    let reopened = Manager::open(root.path())?;
    assert!(reopened.snapshot()?[0].cleared && !manager.log(old)?.is_empty());
    // Its name is free for another, so trying it again takes the next one.
    add()?;
    manager.control(old, Action::Retry)?;
    let job = &manager.snapshot()?[0];
    assert!(!job.cleared && job.state == State::Queued);
    assert!(job.destination.ends_with("test 2.mkv"));
    Ok(())
}
