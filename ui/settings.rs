//! The two choices in the Settings window, and the window itself.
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
    cell::{Cell, OnceCell},
    path::PathBuf,
    sync::mpsc,
};
use yt_download::Manager;

/// Kept beside the queue, where the browser helper reads it too.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Take a link's best format instead of asking.
    pub best_quality: bool,
    /// Start new downloads. Otherwise they are added paused.
    pub start: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            best_quality: false,
            start: true,
        }
    }
}
impl Settings {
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
    settings: Cell<Settings>,
    tx: mpsc::Sender<Task>,
    window: OnceCell<Retained<NSWindow>>,
    /// Highest quality, then starting.
    boxes: OnceCell<[Retained<NSButton>; 2]>,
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
            let Some([best, start]) = self.ivars().boxes.get() else { return };
            // SAFETY: plain reads on the main thread.
            let on = |b: &NSButton| unsafe { b.state() } == NSControlStateValueOn;
            let settings = Settings { best_quality: on(best), start: on(start) };
            self.ivars().settings.set(settings);
            let _ = self.ivars().tx.send(Task::Settings(settings));
        }
    }
);
impl Preferences {
    pub fn new(settings: Settings, tx: mpsc::Sender<Task>) -> Retained<Self> {
        let mtm = MainThreadMarker::new().expect("made on the main thread");
        let this = mtm.alloc::<Self>().set_ivars(State {
            settings: Cell::new(settings),
            tx,
            window: OnceCell::new(),
            boxes: OnceCell::new(),
        });
        // SAFETY: NSObject's init has this signature.
        unsafe { msg_send_id![super(this), init] }
    }
    pub fn settings(&self) -> Settings {
        self.ivars().settings.get()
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
            let Settings {
                best_quality,
                start,
            } = self.settings();
            let checkbox = |title: &str, on: bool| {
                // SAFETY: `changed:` takes the sender. The target outlives its buttons.
                unsafe {
                    let title = NSString::from_str(title);
                    let action = Some(sel!(changed:));
                    let b =
                        NSButton::checkboxWithTitle_target_action(&title, Some(self), action, mtm);
                    b.setState(if on {
                        NSControlStateValueOn
                    } else {
                        NSControlStateValueOff
                    });
                    b.sizeToFit();
                    b
                }
            };
            let best = checkbox("Automatically select highest quality", best_quality);
            let start = checkbox("Automatically start new downloads", start);
            let (a, b) = (best.frame().size, start.frame().size);
            let size = NSSize::new(
                (a.width.max(b.width) + 48.).max(340.),
                a.height + b.height + 52.,
            );
            // SAFETY: a plain window that Rust, not closing it, releases.
            let window = unsafe {
                best.setFrameOrigin(NSPoint::new(24., b.height + 32.));
                start.setFrameOrigin(NSPoint::new(24., 20.));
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
                    view.addSubview(&best);
                    view.addSubview(&start);
                }
            }
            window.center();
            let _ = self.ivars().boxes.set([best, start]);
            window
        })
    }
    /// Draw the window's contents without showing it, then click both
    /// checkboxes. Returns the PNG.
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
