//! The window's own hit testing and keys, driven the way the pointer drives them.
use crate::{
    gpu,
    view::{Adding, Hit, View},
};
use figleaf::text::coretext::CoreText;
use yt_download::{Action, Backend, LogLine, Progress, Snapshot, State};

fn job(id: u64, state: State) -> Snapshot {
    Snapshot {
        id,
        backend: Backend::YtDlp,
        resolved_format: None,
        source_host: Some("example.test".into()),
        format: None,
        title: Some(format!("Download {id}")),
        destination: format!("/tmp/{id}.mkv").into(),
        state,
        error: (state == State::Failed)
            .then(|| "Site requires sign-in. Refresh Cookie Jar.".into()),
        published: state == State::Done,
        progress: (state == State::Running).then_some(Progress {
            bytes: 5,
            total: Some(10),
            bytes_per_second: Some(1e6),
            eta_seconds: Some(5),
        }),
        duration: None,
        uploaded: None,
        finished: None,
        held: false,
        cleared: false,
    }
}
fn view(states: &[State]) -> (View, CoreText) {
    let mut view = View::default();
    let jobs = states.iter().zip(1..).map(|(s, id)| job(id, *s));
    view.set_jobs(jobs.collect());
    (view, gpu::fonts())
}
/// Every place the pointer finds this, on a 4-point grid.
fn places(view: &mut View, text: &mut CoreText, size: [f32; 2], want: Hit) -> Vec<(f32, f32)> {
    view.draw(size[0], size[1], text);
    let mut found = vec![];
    for y in (2..size[1] as i32).step_by(4) {
        for x in (2..size[0] as i32).step_by(4) {
            view.mouse = (x as f32, y as f32);
            if view.hit() == Some(want) {
                found.push(view.mouse);
            }
        }
    }
    found
}
const QUEUE: [f32; 2] = [680., 640.];
const WIDE: [f32; 2] = [1040., 640.];

#[test]
fn tools_are_found_however_the_app_was_opened() {
    let path = |p: &str| crate::tool_path(p.as_ref(), Some("/Users/me".into()));
    let bare = "/usr/bin:/bin:/usr/sbin:/sbin";
    let full = format!("/Users/me/.local/bin:/opt/homebrew/bin:/usr/local/bin:{bare}");
    assert_eq!(path(bare), *full);
    // One that has them already keeps its own order.
    let own = "/venv/bin:/opt/homebrew/bin:/usr/local/bin:/Users/me/.local/bin:/bin";
    assert_eq!(path(own), *own);
}
#[test]
fn a_row_selects_and_its_button_acts() {
    let (mut view, mut text) = view(&[State::Running, State::Failed, State::Done]);
    let retry = Hit::Control(2, Action::Retry);
    let button = places(&mut view, &mut text, QUEUE, retry);
    let row = places(&mut view, &mut text, QUEUE, Hit::Select(2));
    assert!(!button.is_empty() && !row.is_empty());
    // The button is inside the row, which keeps the rest of its place.
    assert!(row.iter().any(|p| p.1 == button[0].1));
    assert!(!places(&mut view, &mut text, QUEUE, Hit::Toggle).is_empty());
    // Hidden, the preview offers nothing to click.
    assert!(places(&mut view, &mut text, QUEUE, Hit::Copy).is_empty());
}
#[test]
fn the_preview_offers_what_the_state_allows() {
    let (mut view, mut text) = view(&[State::Running, State::Failed, State::Done]);
    view.preview = true;
    view.log = Some((
        1,
        vec![LogLine {
            at: 0,
            text: "Reading".into(),
        }],
    ));
    assert!(!places(&mut view, &mut text, WIDE, Hit::Copy).is_empty());
    assert!(places(&mut view, &mut text, WIDE, Hit::Open(1)).is_empty());
    view.select(3);
    // This download has no log, so there is none to copy.
    assert!(places(&mut view, &mut text, WIDE, Hit::Copy).is_empty());
    let open = places(&mut view, &mut text, WIDE, Hit::Open(3));
    // The artwork has its own transport. Only Open and the footer launch externally.
    assert!(!open.is_empty() && open.iter().all(|p| p.1 > 300.));
    assert!(!places(&mut view, &mut text, WIDE, Hit::Playback(3)).is_empty());
    view.select(1);
    assert!(places(&mut view, &mut text, WIDE, Hit::Playback(1)).is_empty());
    view.transport(Hit::Playback(3));
    assert!(view.player.is_none());
    view.select(2);
    assert!(!places(&mut view, &mut text, WIDE, Hit::Browsers).is_empty());
    view.browsers = true;
    let jar = Hit::Control(2, Action::RetryWithJar);
    assert!(!places(&mut view, &mut text, WIDE, jar).is_empty());
    // Choosing another download puts the first choice back.
    view.select(1);
    assert!(!view.browsers);
}
#[test]
fn keys_follow_the_selection() {
    let (mut view, mut text) = view(&[State::Running, State::Failed, State::Done]);
    view.draw(QUEUE[0], QUEUE[1], &mut text);
    assert_eq!(view.enter(), Some(Hit::Control(1, Action::Pause)));
    assert_eq!(view.delete(), Some(Hit::Control(1, Action::Cancel)));
    assert_eq!(view.reveal(), None);
    view.step(1);
    assert_eq!(view.enter(), Some(Hit::Control(2, Action::Retry)));
    assert_eq!(view.delete(), Some(Hit::Remove(2)));
    // The ends hold.
    view.step(5);
    view.step(5);
    assert_eq!(view.enter(), Some(Hit::Open(3)));
    assert_eq!(view.reveal(), Some(Hit::Reveal(3)));
    // Escape closes the message first, then the preview.
    view.preview = true;
    view.message = "Hello".into();
    assert_eq!(view.escape(), Some(Hit::Dismiss));
    view.message.clear();
    assert_eq!(view.escape(), Some(Hit::Toggle));
    view.preview = false;
    assert_eq!(view.escape(), None);
    // While a link is read there is nothing to download, only to cancel.
    view.adding = Some(Adding::new(false));
    assert_eq!(
        (view.enter(), view.delete(), view.space()),
        (None, None, None)
    );
    assert_eq!(view.escape(), Some(Hit::Defaults));
    // Once the link is saved it can be cancelled on purpose, which keeps it listed.
    if let Some(a) = &mut view.adding {
        a.id = Some(4);
    }
    assert_eq!(view.delete(), Some(Hit::Discard));
}
#[test]
fn l_only_opens_the_preview_and_h_only_closes_it() {
    let (mut view, _) = view(&[State::Running, State::Done]);
    assert_eq!(view.hide_preview(), None);
    assert_eq!(view.show_preview(), Some(Hit::Toggle));
    view.preview = true;
    assert_eq!(view.show_preview(), None);
    assert_eq!(view.hide_preview(), Some(Hit::Toggle));
    // Adding a link needs the preview, so neither key touches it.
    view.adding = Some(Adding::new(false));
    assert_eq!((view.show_preview(), view.hide_preview()), (None, None));
    // Without a download there is nothing to show.
    view.adding = None;
    view.preview = false;
    view.set_jobs(vec![]);
    assert_eq!(view.show_preview(), None);
}
#[test]
fn clear_is_offered_for_everything_that_is_over() {
    let states = [
        State::Running,
        State::Failed,
        State::Done,
        State::Cancelled,
        State::Archived,
    ];
    let (mut view, mut text) = view(&states);
    assert_eq!(view.finished(), [5, 4, 3]);
    // One list, so one button, above the first row.
    let clear = places(&mut view, &mut text, QUEUE, Hit::Clear);
    let row = places(&mut view, &mut text, QUEUE, Hit::Select(5));
    assert!(!clear.is_empty() && clear.iter().all(|p| p.1 < row[0].1));
    view.set_jobs(vec![job(1, State::Running), job(2, State::Failed)]);
    assert!(places(&mut view, &mut text, QUEUE, Hit::Clear).is_empty());
}
#[test]
fn pointing_never_changes_the_selection() {
    let (mut view, mut text) = view(&[State::Running, State::Failed, State::Done]);
    view.preview = true;
    places(&mut view, &mut text, WIDE, Hit::Select(3));
    assert_eq!(view.cursor, Some(1));
}
#[test]
fn removing_the_selected_download_keeps_the_place() {
    let (mut view, _) = view(&[State::Failed, State::Failed, State::Failed]);
    // Newest first: 3, 2, 1.
    view.select(2);
    view.set_jobs(vec![job(1, State::Failed), job(3, State::Failed)]);
    assert_eq!(view.cursor, Some(1));
    view.set_jobs(vec![]);
    assert_eq!(
        (view.cursor, view.enter(), view.space()),
        (None, None, None)
    );
}
#[test]
fn scrolled_rows_stay_out_of_the_header_and_footer() {
    let (mut view, mut text) = view(&[State::Done; 30]);
    let size = [640., 360.];
    view.draw(size[0], size[1], &mut text);
    view.mouse = (300., 200.);
    view.scroll(95.);
    for id in 1..=30 {
        for (_, y) in places(&mut view, &mut text, size, Hit::Select(id)) {
            assert!((52. ..=316.).contains(&y), "row {id} at {y}");
        }
    }
    // Stepping to the last row brings it into view.
    view.step(40);
    assert!(!places(&mut view, &mut text, size, Hit::Select(1)).is_empty());
}

#[test]
fn metadata_log_and_selection_are_independent() {
    let (mut v, mut fonts) = view(&[State::Running, State::Done]);
    v.preview = true;
    let doc = serde_json::json!({"title":"Title","formats":[{"width":1920}],"description":"a paragraph ".repeat(120)});
    v.inspector.load(1, Some(doc.clone()));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&v.inspector.copy()).unwrap(),
        doc
    );
    assert!(!places(&mut v, &mut fonts, WIDE, Hit::CopyMetadata).is_empty());
    v.mouse = (900., 490.);
    v.scroll(120.);
    assert_eq!(v.cursor, Some(1));
    assert!(!places(&mut v, &mut fonts, WIDE, Hit::Details(true)).is_empty());
    v.inspector.log = true;
    assert!(places(&mut v, &mut fonts, WIDE, Hit::CopyMetadata).is_empty());
    assert!(!places(&mut v, &mut fonts, WIDE, Hit::Details(false)).is_empty());
    v.inspector.log = false;
    v.select(2);
    assert!(places(&mut v, &mut fonts, WIDE, Hit::CopyMetadata).is_empty());
}

#[test]
fn caption_stays_below_the_picture_and_clear_of_file_actions() {
    use figleaf::paint::Item;
    for state in [State::Running, State::Queued, State::Failed, State::Done] {
        let (mut v, mut text) = view(&[state]);
        v.preview = true;
        v.picture = Some((1, crate::fixture(2, [320, 180])));
        v.jobs[0].title = Some("A long movie title ".repeat(15));
        for [w, h] in [crate::PREVIEW_LEAST, WIDE, [1040., 780.]] {
            for mouse in [(0., 0.), (w - 30., 100.)] {
                v.mouse = mouse;
                let frame = v.draw(w, h, &mut text);
                let mut bottom = None;
                let mut heading = None;
                for item in frame.live.items() {
                    match item {
                        Item::Shape(shape)
                            if shape.rect.w >= 480.
                                && shape
                                    .fills
                                    .iter()
                                    .any(|p| matches!(p, figleaf::Paint::Image(_))) =>
                        {
                            let r = shape.transform.bounds(shape.rect);
                            bottom = Some(r.y + r.h);
                        }
                        Item::Text(t) if t.size == 20. && t.string.starts_with("A long movie") => {
                            heading = Some(t.transform.bounds(t.rect));
                        }
                        _ => {}
                    }
                }
                let title = heading.expect("visible title even on hover");
                assert!(title.y >= bottom.unwrap() + 8.);
                if state == State::Done {
                    v.mouse = (title.x + title.w + 24., title.y + 10.);
                    assert_eq!(v.hit(), Some(Hit::Open(1)));
                }
            }
        }
    }
}

#[test]
fn formats_and_quality_preference_fit_above_the_save_row() {
    use crate::preview::{Choice, Draft};
    let (mut v, mut text) = view(&[State::Running]);
    v.preview = true;
    let mut adding = Adding::new(true);
    adding.draft = Some(Draft {
        title: "A week in the high cabin".into(),
        options: ["2160p", "1080p", "720p", "Audio only"]
            .into_iter()
            .map(|label| Choice {
                label: label.into(),
                selector: None,
                bytes: None,
            })
            .collect(),
        ..Default::default()
    });
    v.adding = Some(adding);
    for (size, last) in [(WIDE, 3), (crate::PREVIEW_LEAST, 1)] {
        let mut previous = 0.;
        for hit in [Hit::Always, Hit::Choose(0), Hit::Choose(last), Hit::Folder] {
            let points = places(&mut v, &mut text, size, hit);
            assert!(points.first().is_some_and(|p| p.1 > previous), "{hit:?}");
            previous = points.last().unwrap().1;
        }
        assert!(previous < size[1] - 44.);
    }
}

#[test]
fn landscape_preview_fits_the_pane_and_keeps_file_actions_accessible() {
    let (mut v, mut text) = view(&[State::Done]);
    v.preview = true;
    v.inspector
        .load(1, Some(serde_json::json!({"title":"Test"})));
    for (window, picture, height) in [
        (WIDE, [320, 180], 360.),
        (WIDE, [320, 120], 240.),
        ([1040., 800.], [320, 240], 480.),
        (WIDE, [180, 320], 306.),
        (crate::PREVIEW_LEAST, [320, 180], 204.),
    ] {
        v.picture = Some((1, crate::fixture(2, picture)));
        v.draw(window[0], window[1], &mut text);
        let bottom = crate::view::HEADER + height;
        v.mouse = (window[0] - 10., bottom - 1.);
        assert_eq!(v.hit(), Some(Hit::Playback(1)));
        v.mouse.1 = bottom + 1.;
        assert_eq!(v.hit(), None);
        for hit in [Hit::Open(1), Hit::Reveal(1), Hit::CopyMetadata] {
            assert!(!places(&mut v, &mut text, window, hit).is_empty());
        }
    }
}

#[test]
#[ignore = "run via tests/playback.py with a local movie and null audio output"]
fn embedded_playback() {
    use crate::player::Playback;
    use std::time::{Duration, Instant};
    fn wait(v: &mut View, check: impl Fn(&Playback) -> bool) {
        let start = Instant::now();
        loop {
            v.refresh_player();
            let p = &v.player.as_ref().expect(&v.message).state;
            if check(p) {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "ready={} video={} time={}/{} paused={} muted={} ended={}",
                p.ready,
                p.frame.is_some(),
                p.position,
                p.duration,
                p.paused,
                p.muted,
                p.ended
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    let dir = std::path::PathBuf::from(std::env::var_os("PLAYER_FIXTURES").unwrap());
    let (mut v, mut text) = view(&[State::Done, State::Done]);
    v.preview = true;
    v.jobs[0].destination = dir.join("movie.mkv");
    v.jobs[1].destination = dir.join("audio.mkv");
    v.sizes.insert(2, 1_200_000);
    v.jobs[0].duration = Some(6.);
    v.jobs[0].title = Some("Afternoon in the studio".into());
    v.jobs[0].resolved_format = Some("640x360 · avc1 · aac".into());
    v.covers.insert(2, crate::fixture(2, [320, 180]));
    v.inspector.load(
        2,
        Some(serde_json::json!({"title":"Test video","duration":6})),
    );
    let capture = std::env::var_os("PLAYER_CAPTURE").map(std::path::PathBuf::from);
    let mut gpu = capture.as_ref().map(|_| gpu::Gpu::new(None));
    if let (Some(gpu), Some(dir)) = (&mut gpu, &capture) {
        let canvas = v.draw(WIDE[0], WIDE[1], &mut gpu.text);
        gpu.capture(&canvas, WIDE, &dir.join("poster.png"));
    }
    let poster = v.draw(WIDE[0], WIDE[1], &mut text);
    let now = Instant::now();
    v.follow_preview(now);
    assert!(v.player.is_none());
    v.follow_preview(now + Duration::from_millis(200));
    // Opening the decoder must leave the poster free of loading overlays.
    assert!(!v.player.as_ref().unwrap().state.ready);
    assert!(poster == v.draw(WIDE[0], WIDE[1], &mut text));
    wait(&mut v, |p| p.ready && p.frame.is_some() && p.paused);
    // The windowless test uses a controlled frame budget unless running the
    // release renderer. Keep PNG readback and encoding out of the measurement.
    let draw = if let Some(gpu) = &mut gpu {
        let start = Instant::now();
        let canvas = v.draw(WIDE[0], WIDE[1], &mut gpu.text);
        gpu.offscreen(&canvas, WIDE);
        let elapsed = start.elapsed();
        eprintln!("First decoded preview frame submitted in {elapsed:?}");
        elapsed
    } else {
        Duration::from_millis(4)
    };
    let p = v.player.as_mut().unwrap();
    assert!(p.state.muted);
    assert!((p.state.fps - 24.).abs() < 0.1);
    p.presented(draw);
    let mut shot = |v: &mut View, size: [f32; 2], name: &str| {
        if let (Some(gpu), Some(dir)) = (&mut gpu, &capture) {
            let start = Instant::now();
            let canvas = v.draw(size[0], size[1], &mut gpu.text);
            if matches!(name, "fullscreen" | "restored") {
                gpu.offscreen(&canvas, size);
                eprintln!(
                    "First {name} frame submitted offscreen in {:?}",
                    start.elapsed()
                );
            }
            gpu.capture(&canvas, size, &dir.join(format!("{name}.png")));
        }
    };
    wait(&mut v, |p| !p.paused && p.position > 0.1);
    let first = v.player.as_ref().unwrap().state.frame.clone().unwrap();
    assert_eq!(first.size, [640, 360]);
    wait(&mut v, |p| {
        p.position > 0.3 && p.frame.as_ref() != Some(&first)
    });
    shot(&mut v, WIDE, "playing");
    v.draw(WIDE[0], WIDE[1], &mut text);
    v.mouse = (720., 393.);
    assert_eq!(v.hit(), Some(Hit::Playback(2))); // no timeline until hover
    v.draw(WIDE[0], WIDE[1], &mut text);
    assert_eq!(v.hit(), Some(Hit::Seek(2)));
    shot(&mut v, WIDE, "hover");

    // Reusing a layout must still update the transport and preserve hit order.
    let [w, h] = WIDE;
    let playing = v.draw(w, h, &mut text);
    let at = v.player.as_ref().unwrap().state.position;
    wait(&mut v, |p| p.position > at + 0.1);
    let next = v.playback_frame(w, h, &mut text);
    assert!(std::rc::Rc::ptr_eq(
        playing.base.as_ref().unwrap(),
        next.base.as_ref().unwrap(),
    ));
    assert!(playing.live != next.live);
    assert_eq!(v.hit(), Some(Hit::Seek(2)));
    assert!(next == v.draw(w, h, &mut text));

    // A transfer update changes only the live items. Resizing or
    // changing the row itself must refresh the cached content as well.
    let jobs = v.jobs.clone();
    let mut running = job(3, State::Running);
    let mut update = |v: &mut View, row: Snapshot| {
        let mut list = jobs.clone();
        list.push(row);
        v.set_jobs(list);
        v.playback_frame(w, h, &mut text)
    };
    let a = update(&mut v, running.clone());
    running.progress.as_mut().unwrap().bytes += 1;
    let b = update(&mut v, running.clone());
    assert!(a.base.is_some() && a.base == b.base && a.live != b.live);
    running.state = State::Failed;
    let failed = update(&mut v, running);
    assert!(failed.base != b.base);
    let [small_w, small_h] = crate::PREVIEW_LEAST;
    let small = v.playback_frame(small_w, small_h, &mut text);
    assert!(small.base != failed.base);
    assert!(small == v.draw(small_w, small_h, &mut text));
    v.set_jobs(jobs);
    v.playback_frame(w, h, &mut text);
    v.mouse = (720., 125.);
    assert_eq!(v.hit(), Some(Hit::Playback(2)));

    // Both transitions must paint the very same decoded frame immediately,
    // then keep advancing past the single-click deadline without pausing.
    let full = [1440., 900.];
    for entering in [true, false] {
        let before = v.player.as_ref().unwrap().state.clone();
        let now = Instant::now();
        v.video_click(2, now + Duration::from_millis(120));
        v.mouse.0 += 2.;
        assert!(v.video_double_click(now + Duration::from_millis(80)));
        v.set_fullscreen(entering);
        let size = if entering { full } else { WIDE };
        let canvas = v.draw(size[0], size[1], &mut text);
        let current = &v.player.as_ref().unwrap().state;
        assert_eq!(current.position, before.position);
        assert!(std::sync::Arc::ptr_eq(
            &current.frame.as_ref().unwrap().rgba,
            &before.frame.as_ref().unwrap().rgba
        ));
        assert!(current.muted && !current.paused);
        if entering {
            assert!(canvas.base.is_none());
            assert_eq!(canvas.live.items().len(), 2); // black background and video only
            v.mouse = (100., 100.);
            assert_eq!(v.hit(), Some(Hit::Playback(2)));
            shot(&mut v, full, "fullscreen");
            v.mouse = (720., full[1] - 19.);
            v.draw(full[0], full[1], &mut text);
            assert_eq!(v.hit(), Some(Hit::Seek(2)));
            shot(&mut v, full, "fullscreen-controls");
            v.mouse = (720., 450.);
        } else {
            shot(&mut v, WIDE, "restored");
            v.mouse = (720., 125.);
        }
        assert_eq!(v.hit(), Some(Hit::Playback(2)));
        wait(&mut v, |p| {
            assert!(!p.paused && p.muted && p.position >= before.position);
            p.position > before.position + 0.16 && p.frame != before.frame
        });
    }
    v.video_click(2, Instant::now() + Duration::from_millis(40));
    wait(&mut v, |p| p.paused);
    let bar = places(&mut v, &mut text, WIDE, Hit::Seek(2));
    let left = bar.iter().map(|p| p.0).reduce(f32::min).unwrap();
    let right = bar.iter().map(|p| p.0).reduce(f32::max).unwrap();
    v.mouse = ((left + right) / 2., bar[0].1);
    v.transport(v.hit().unwrap());
    wait(&mut v, |p| (p.position - 3.).abs() < 0.1 && p.paused);
    v.mouse = (100., 100.);
    shot(&mut v, WIDE, "paused-title");
    v.mouse = (720., 160.);
    let mute = places(&mut v, &mut text, WIDE, Hit::Mute(2));
    v.mouse = mute[0];
    v.transport(v.hit().unwrap());
    wait(&mut v, |p| !p.muted);
    shot(&mut v, WIDE, "paused");
    v.mouse = (560., 120.);
    shot(&mut v, crate::PREVIEW_LEAST, "small");
    v.draw(WIDE[0], WIDE[1], &mut text);
    v.mouse = (right - 25., bar[0].1);
    v.transport(v.hit().unwrap());
    wait(&mut v, |p| p.position > 5.);
    v.transport(Hit::Playback(2));
    wait(&mut v, |p| p.ended);
    v.transport(Hit::Playback(2));
    wait(&mut v, |p| !p.ended && !p.paused && p.position < 1.);
    v.select(1);
    assert!(v.player.is_none());
    v.follow_preview(Instant::now());
    v.transport(Hit::Playback(1));
    wait(&mut v, |p| p.ready && p.position > 0.1 && p.frame.is_none());
    assert!(v.player.as_ref().unwrap().state.muted);
    // A slow draw leaves the frame paused. A click still plays it.
    v.select(2);
    let next = Instant::now();
    v.follow_preview(next);
    v.follow_preview(next + Duration::from_millis(200));
    wait(&mut v, |p| p.ready && p.frame.is_some() && p.paused);
    v.player
        .as_mut()
        .unwrap()
        .presented(Duration::from_millis(90));
    assert!(!v.player.as_ref().unwrap().probing());
    v.transport(Hit::Playback(2));
    wait(&mut v, |p| !p.paused && p.position > 0.1);
    v.set_jobs(vec![]);
    assert!(v.player.is_none());
    let mut broken = job(3, State::Done);
    broken.destination = dir.join("broken.mkv");
    std::fs::write(&broken.destination, b"not a movie").unwrap();
    v.set_jobs(vec![broken]);
    v.sizes.insert(3, 11);
    v.mouse = (100., 100.);
    v.transport(Hit::Playback(3));
    let until = Instant::now() + Duration::from_secs(5);
    while v.player.is_some() && Instant::now() < until {
        v.refresh_player();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(v.player.is_none() && v.message.contains("Open"));
    shot(&mut v, crate::PREVIEW_LEAST, "error");
}

#[test]
fn missing_movie_keeps_the_external_open_action() {
    let (mut v, mut text) = view(&[State::Done]);
    let root = tempfile::tempdir().unwrap();
    v.jobs[0].destination = root.path().join("missing.mkv");
    v.preview = true;
    let now = std::time::Instant::now();
    v.follow_preview(now);
    v.follow_preview(now + std::time::Duration::from_millis(200));
    for automatic in [true, false] {
        assert!(v.player.is_some());
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while v.player.is_some() && std::time::Instant::now() < until {
            v.refresh_player();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(v.player.is_none());
        if automatic {
            assert!(v.message.is_empty());
            v.follow_preview(now + std::time::Duration::from_secs(3));
            assert!(v.player.is_none());
            v.transport(Hit::Playback(1));
        }
    }
    assert!(v.message.contains("moved or deleted"));
    assert!(!places(&mut v, &mut text, WIDE, Hit::Open(1)).is_empty());
}

#[test]
fn history_lists_what_was_cleared() {
    let (mut v, mut text) = view(&[State::Running, State::Done, State::Done]);
    let mut jobs = v.jobs.clone();
    jobs.iter_mut().find(|j| j.id == 2).unwrap().cleared = true;
    v.set_jobs(jobs);
    let ids = |v: &View| v.jobs.iter().map(|j| j.id).collect::<Vec<_>>();
    assert_eq!(ids(&v), [1, 3]);
    assert!(places(&mut v, &mut text, QUEUE, Hit::History).is_empty());
    v.toggle_history();
    assert_eq!(ids(&v), [1, 3, 2]);
    assert!(!places(&mut v, &mut text, QUEUE, Hit::History).is_empty());
    assert!(places(&mut v, &mut text, QUEUE, Hit::Clear).is_empty());
    v.select(2);
    assert_eq!(v.escape(), Some(Hit::History));
    v.toggle_history();
    assert_eq!((ids(&v), v.cursor), (vec![1, 3], Some(3)));
}
#[test]
fn a_right_click_finds_the_entry_under_the_pointer() {
    let (mut v, mut text) = view(&[State::Running, State::Failed, State::Done]);
    let retry = places(&mut v, &mut text, QUEUE, Hit::Control(2, Action::Retry));
    for (at, want) in [
        (retry[0], Some(2)),
        ((300., 20.), None),
        ((300., 630.), None),
    ] {
        v.mouse = at;
        assert_eq!(v.entry().map(|j| j.id), want);
    }
    // The selection stays where it was.
    assert_eq!(v.cursor, Some(1));
}

#[test]
fn figma_queue_uses_tinted_states_and_compact_row_geometry() {
    use figleaf::{Paint, paint::Item};
    let (mut v, mut text) = view(&[State::Running, State::Failed, State::Done]);
    for width in [680., 1440.] {
        let frame = v.draw(width, 640., &mut text);
        let mut selection = false;
        let mut failure = false;
        let mut retry = false;
        let mut status = false;
        let mut finished = false;
        for item in frame.live.items() {
            match item {
                Item::Shape(s) => {
                    let r = s.transform.bounds(s.rect);
                    if r.w == width - 16. && r.h == 62. {
                        if let Some(Paint::Solid(color)) = s.fills.first() {
                            selection |= *color == [1., 1., 1., 0.04];
                            failure |= *color == [1., 0., 0., 0.15];
                        }
                    }
                    retry |= s.stroke.is_some_and(|stroke| {
                        s.stroke_weights == Some([1.; 4])
                            && stroke.color[0] > 0.95
                            && stroke.color[1] == 1.
                            && stroke.color[2] == 0.
                    }) && r.h == 24.;
                }
                Item::Text(t) => {
                    let r = t.transform.bounds(t.rect);
                    if t.string == "Download 1" {
                        assert_eq!(r.x, 111.); // 8 + 6 + 85 + 12
                    }
                    if t.string.contains("sec left") && r.y < 152. {
                        status = t.size == 12.;
                    }
                    if t.string == "Download 3" {
                        finished = t.color == figleaf::hex(0xf6f6fb) && r.x == 128.;
                    }
                }
                _ => {}
            }
        }
        assert!(
            selection && failure && retry && status && finished,
            "width={width}: selection={selection} failure={failure} retry={retry} status={status} finished={finished}"
        );
    }
}

#[test]
fn only_the_selected_or_hovered_row_has_a_glowing_bar() {
    use figleaf::{Paint, hex, paint::Item};
    let (mut v, mut text) = view(&[State::Running, State::Running, State::Running]);
    v.cursor = Some(1);
    let third = places(&mut v, &mut text, QUEUE, Hit::Select(3));
    v.mouse = third[third.len() / 2];
    let frame = v.draw(QUEUE[0], QUEUE[1], &mut text);
    let mut bars: Vec<(f32, bool)> = frame
        .live
        .items()
        .iter()
        .filter_map(|item| {
            let Item::Shape(s) = item else { return None };
            let r = s.transform.bounds(s.rect);
            let accent = hex(0xf6ff00);
            let bar = r.h == 10.
                && matches!(s.fills.first(), Some(Paint::Solid(c))
                    if c.iter().zip(accent).all(|(a, b)| (a - b).abs() < 0.01));
            bar.then_some((r.y, !s.shadows.is_empty()))
        })
        .collect();
    bars.sort_by(|a, b| a.0.total_cmp(&b.0));
    let glow: Vec<bool> = bars.iter().map(|(_, glow)| *glow).collect();
    assert_eq!(glow, [true, false, true]);
}
