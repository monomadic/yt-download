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
    // The play circle, the button and the footer's command.
    assert!(open.iter().any(|p| p.1 < 300.) && open.iter().any(|p| p.1 > 300. && p.1 < 590.));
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
