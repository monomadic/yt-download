//! The choices in the Settings window, and the window itself.
use crate::controller::Task;
use anyhow::Result;
use objc2::{
    ClassType, DeclaredClass, declare_class, msg_send_id,
    mutability::MainThreadOnly,
    rc::Retained,
    runtime::{AnyObject, NSObject},
    sel,
};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSButton, NSControlStateValueOff, NSControlStateValueOn,
    NSMenuItem, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{MainThreadMarker, NSPoint, NSRect, NSSize, NSString, ns_string};
use std::{
    cell::{OnceCell, RefCell},
    path::PathBuf,
    sync::mpsc,
};
use yt_download::Manager;

/// Kept beside the queue, where the browser helper reads it too.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Take a link's best format instead of asking.
    pub best_quality: bool,
    /// Take this quality, or the closest to it, instead of asking.
    pub quality: Option<String>,
    /// Start new downloads. Otherwise they are added paused.
    pub start: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            best_quality: false,
            quality: None,
            start: true,
        }
    }
}
impl Settings {
    /// Whether a link's format is settled without asking.
    pub fn decided(&self) -> bool {
        self.best_quality || self.quality.is_some()
    }
    fn path(manager: &Manager) -> PathBuf {
        manager.artwork_dir().with_file_name("settings.json")
    }
    pub fn load(manager: &Manager) -> Self {
        std::fs::read(Self::path(manager))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }
    pub fn save(&self, manager: &Manager) -> Result<()> {
        Ok(std::fs::write(
            Self::path(manager),
            serde_json::to_vec(self)?,
        )?)
    }
}

pub struct State {
    settings: RefCell<Settings>,
    tx: mpsc::Sender<Task>,
    window: OnceCell<Retained<NSWindow>>,
    /// Highest quality, the quality chosen when adding a link, then starting.
    boxes: OnceCell<[Retained<NSButton>; 3]>,
}
declare_class!(
    /// Answers the menu item and the checkboxes.
    pub struct Preferences;

    // SAFETY: NSObject may be subclassed freely, and Preferences has no Drop.
    unsafe impl ClassType for Preferences {
        type Super = NSObject;
        type Mutability = MainThreadOnly;
        const NAME: &'static str = "YTDownloadPreferences";
    }
    impl DeclaredClass for Preferences {
        type Ivars = State;
    }
    unsafe impl Preferences {
        #[method(show:)]
        fn show(&self, _sender: Option<&AnyObject>) {
            self.window().makeKeyAndOrderFront(None);
        }
        #[method(changed:)]
        fn changed(&self, _sender: Option<&AnyObject>) {
            let Some([best, quality, start]) = self.ivars().boxes.get() else { return };
            // SAFETY: plain reads on the main thread.
            let on = |b: &NSButton| unsafe { b.state() } == NSControlStateValueOn;
            // The highest quality replaces a particular one.
            let kept = on(quality) && !on(best);
            self.set(Settings {
                best_quality: on(best),
                quality: self.settings().quality.filter(|_| kept),
                start: on(start),
            });
        }
    }
);
impl Preferences {
    pub fn new(settings: Settings, tx: mpsc::Sender<Task>) -> Retained<Self> {
        let mtm = MainThreadMarker::new().expect("made on the main thread");
        let this = mtm.alloc::<Self>().set_ivars(State {
            settings: RefCell::new(settings),
            tx,
            window: OnceCell::new(),
            boxes: OnceCell::new(),
        });
        // SAFETY: NSObject's init has this signature.
        unsafe { msg_send_id![super(this), init] }
    }
    pub fn settings(&self) -> Settings {
        self.ivars().settings.borrow().clone()
    }
    /// Use these from now on, save them and show them.
    pub fn set(&self, settings: Settings) {
        *self.ivars().settings.borrow_mut() = settings.clone();
        self.refresh();
        let _ = self.ivars().tx.send(Task::Settings(settings));
    }
    fn refresh(&self) {
        let Some([best, quality, start]) = self.ivars().boxes.get() else {
            return;
        };
        let settings = self.settings();
        let title = match &settings.quality {
            Some(q) => format!("Always choose {q}"),
            None => "Always choose one quality (tick it when adding a link)".into(),
        };
        // SAFETY: plain setters on the main thread.
        unsafe {
            for (b, on) in [
                (best, settings.best_quality),
                (quality, settings.quality.is_some()),
                (start, settings.start),
            ] {
                b.setState(if on {
                    NSControlStateValueOn
                } else {
                    NSControlStateValueOff
                });
            }
            quality.setTitle(&NSString::from_str(&title));
            // It can only be turned off here. The prompt says which quality.
            quality.setEnabled(settings.quality.is_some());
        }
    }
    /// Put Settings where Mac apps have it: below About in the app's own menu.
    pub fn add_to_menu(&self) {
        let mtm = MainThreadMarker::from(self);
        // SAFETY: AppKit's menus, used on the main thread. The menu does not
        // retain its target, which lives as long as the app.
        unsafe {
            let menu = NSApplication::sharedApplication(mtm)
                .mainMenu()
                .and_then(|m| m.itemAtIndex(0))
                .and_then(|i| i.submenu());
            let Some(menu) = menu else { return };
            let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                ns_string!("Settings…"),
                Some(sel!(show:)),
                ns_string!(","),
            );
            item.setTarget(Some(self));
            menu.insertItem_atIndex(&NSMenuItem::separatorItem(mtm), 1);
            menu.insertItem_atIndex(&item, 2);
        }
    }
    fn window(&self) -> &NSWindow {
        self.ivars().window.get_or_init(|| {
            let mtm = MainThreadMarker::from(self);
            let checkbox = |title: &str| {
                // SAFETY: `changed:` takes the sender. The target outlives its buttons.
                unsafe {
                    let title = NSString::from_str(title);
                    let action = Some(sel!(changed:));
                    let b =
                        NSButton::checkboxWithTitle_target_action(&title, Some(self), action, mtm);
                    b.sizeToFit();
                    b
                }
            };
            let best = checkbox("Automatically select highest quality");
            // As wide as the longest title it is given.
            let quality = checkbox("Always choose one quality (tick it when adding a link)");
            let start = checkbox("Automatically start new downloads");
            let step = start.frame().size.height + 12.;
            let size = NSSize::new(quality.frame().size.width + 48., step * 3. + 28.);
            // SAFETY: a plain window that Rust, not closing it, releases.
            let window = unsafe {
                for (i, b) in [&start, &quality, &best].into_iter().enumerate() {
                    b.setFrameOrigin(NSPoint::new(24., 20. + step * i as f64));
                }
                let w = NSWindow::initWithContentRect_styleMask_backing_defer(
                    mtm.alloc(),
                    NSRect::new(NSPoint::new(0., 0.), size),
                    NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
                    NSBackingStoreType::NSBackingStoreBuffered,
                    true,
                );
                w.setReleasedWhenClosed(false);
                w
            };
            window.setTitle(ns_string!("Settings"));
            if let Some(view) = window.contentView() {
                // SAFETY: fresh views on the main thread.
                unsafe {
                    for b in [&best, &quality, &start] {
                        view.addSubview(b);
                    }
                }
            }
            window.center();
            let _ = self.ivars().boxes.set([best, quality, start]);
            self.refresh();
            window
        })
    }
    /// Draw the window's contents without showing it, then click the
    /// checkboxes that are not greyed out. Returns the PNG.
    pub fn capture(&self) -> Vec<u8> {
        use objc2_app_kit::NSBitmapImageFileType;
        use objc2_foundation::NSDictionary;
        let view = self.window().contentView().unwrap();
        // SAFETY: drawing and clicking views on the main thread.
        unsafe {
            let image = view
                .bitmapImageRepForCachingDisplayInRect(view.bounds())
                .unwrap();
            view.cacheDisplayInRect_toBitmapImageRep(view.bounds(), &image);
            for b in self.ivars().boxes.get().unwrap() {
                b.performClick(None);
            }
            image
                .representationUsingType_properties(
                    NSBitmapImageFileType::PNG,
                    &NSDictionary::new(),
                )
                .unwrap()
                .bytes()
                .to_vec()
        }
    }
}
