//! The View menu, Update, and the menu a right click on a download opens.
use crate::{updates::UPDATES, view::Hit};
use objc2::{
    ClassType, DeclaredClass, declare_class, msg_send, msg_send_id,
    mutability::MainThreadOnly,
    rc::Retained,
    runtime::{AnyObject, NSObject, Sel},
    sel,
};
use objc2_app_kit::{
    NSApplication, NSControlStateValueOff, NSControlStateValueOn, NSEvent, NSMenu, NSMenuItem,
    NSWorkspace,
};
use objc2_foundation::{MainThreadMarker, NSString, ns_string};
use std::{
    cell::{OnceCell, RefCell},
    sync::mpsc,
};
use yt_download::{Snapshot, State};

pub const BONBON: &str = "local.bonbon.browser";

pub struct Ivars {
    tx: mpsc::Sender<Hit>,
    history: OnceCell<Retained<NSMenuItem>>,
    /// The menu about to open.
    next: RefCell<Option<Retained<NSMenu>>>,
}
declare_class!(
    /// Answers the menu items. Their tags hold the download's ID.
    pub struct Menus;

    // SAFETY: NSObject may be subclassed freely, and Menus has no Drop.
    unsafe impl ClassType for Menus {
        type Super = NSObject;
        type Mutability = MainThreadOnly;
        const NAME: &'static str = "YTDownloadMenus";
    }
    impl DeclaredClass for Menus {
        type Ivars = Ivars;
    }
    unsafe impl Menus {
        #[method(update:)]
        fn update(&self, _sender: Option<&AnyObject>) {
            UPDATES.start(0);
        }
        #[method(history:)]
        fn history(&self, _sender: Option<&AnyObject>) {
            self.send(Hit::History);
        }
        #[method(remove:)]
        fn remove(&self, sender: &NSMenuItem) {
            self.send(Hit::Remove(id(sender)));
        }
        #[method(reveal:)]
        fn reveal(&self, sender: &NSMenuItem) {
            self.send(Hit::Reveal(id(sender)));
        }
        #[method(bonbon:)]
        fn bonbon(&self, sender: &NSMenuItem) {
            self.send(Hit::Bonbon(id(sender)));
        }
        #[method(pop:)]
        fn pop(&self, _sender: Option<&AnyObject>) {
            let menu = self.ivars().next.take();
            if let Some(menu) = menu {
                // SAFETY: on the main thread. Without a view the place is on the screen.
                unsafe {
                    menu.popUpMenuPositioningItem_atLocation_inView(
                        None,
                        NSEvent::mouseLocation(),
                        None,
                    );
                }
            }
        }
    }
);
fn id(item: &NSMenuItem) -> u64 {
    // SAFETY: a plain read on the main thread.
    unsafe { item.tag() as u64 }
}
/// Whether Bonbon is installed, wherever it is.
fn bonbon() -> bool {
    // SAFETY: a Launch Services lookup on the main thread.
    unsafe {
        NSWorkspace::sharedWorkspace()
            .URLForApplicationWithBundleIdentifier(&NSString::from_str(BONBON))
            .is_some()
    }
}
impl Menus {
    pub fn new(tx: mpsc::Sender<Hit>) -> Retained<Self> {
        let mtm = MainThreadMarker::new().expect("made on the main thread");
        let this = mtm.alloc::<Self>().set_ivars(Ivars {
            tx,
            history: OnceCell::new(),
            next: RefCell::new(None),
        });
        // SAFETY: NSObject's init has this signature.
        unsafe { msg_send_id![super(this), init] }
    }
    fn send(&self, hit: Hit) {
        let _ = self.ivars().tx.send(hit);
    }
    fn item(&self, title: &str, action: Sel, key: &NSString) -> Retained<NSMenuItem> {
        // SAFETY: the actions are this class's own. The item does not retain its
        // target, which lives as long as the app.
        unsafe {
            let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                MainThreadMarker::from(self).alloc(),
                &NSString::from_str(title),
                Some(action),
                key,
            );
            item.setTarget(Some(self));
            item
        }
    }
    /// Put View after the app's own menu, and Update below About in that one.
    pub fn add_to_menu(&self) {
        let mtm = MainThreadMarker::from(self);
        // SAFETY: AppKit's menus, used on the main thread.
        let Some(bar) = (unsafe { NSApplication::sharedApplication(mtm).mainMenu() }) else {
            return;
        };
        // SAFETY: as above.
        if let Some(menu) = unsafe { bar.itemAtIndex(0).and_then(|i| i.submenu()) } {
            let update = self.item("Update", sel!(update:), ns_string!(""));
            // SAFETY: as above.
            unsafe { menu.insertItem_atIndex(&update, 1) };
        }
        let history = self.item("History", sel!(history:), ns_string!("y"));
        // SAFETY: as above.
        let menu = unsafe { NSMenu::initWithTitle(mtm.alloc(), ns_string!("View")) };
        menu.addItem(&history);
        let view = NSMenuItem::new(mtm);
        view.setSubmenu(Some(&menu));
        bar.addItem(&view);
        let _ = self.ivars().history.set(history);
    }
    /// Tick History while it is showing.
    pub fn show_history(&self, on: bool) {
        if let Some(item) = self.ivars().history.get() {
            // SAFETY: a plain setter on the main thread.
            unsafe {
                item.setState(if on {
                    NSControlStateValueOn
                } else {
                    NSControlStateValueOff
                });
            }
        }
    }
    fn entry(&self, job: &Snapshot, bonbon: bool) -> Retained<NSMenu> {
        let menu = NSMenu::new(MainThreadMarker::from(self));
        let saved = job.state == State::Done;
        let mut items = vec![
            ("Delete", sel!(remove:), job.state != State::Recording),
            ("Reveal", sel!(reveal:), saved),
        ];
        if bonbon {
            items.push(("BonBon", sel!(bonbon:), saved));
        }
        // SAFETY: plain setters on the main thread.
        unsafe {
            menu.setAutoenablesItems(false);
            for (title, action, enabled) in items {
                let item = self.item(title, action, ns_string!(""));
                item.setTag(job.id as isize);
                item.setEnabled(enabled);
                menu.addItem(&item);
            }
        }
        menu
    }
    /// Open a download's menu at the pointer. It opens after the current event,
    /// so that the window keeps drawing behind it.
    pub fn open(&self, job: &Snapshot) {
        *self.ivars().next.borrow_mut() = Some(self.entry(job, bonbon()));
        // SAFETY: NSObject's method, with this class's own action.
        unsafe {
            let _: () = msg_send![self, performSelector: sel!(pop:),
                withObject: None::<&AnyObject>, afterDelay: 0f64];
        }
    }
    /// Choose every enabled item of a download's menu without showing it.
    /// Returns the titles, without those that are greyed out.
    pub fn choose_all(&self, job: &Snapshot, bonbon: bool) -> Vec<String> {
        // Actions are sent through the application, which has to exist.
        NSApplication::sharedApplication(MainThreadMarker::from(self));
        let menu = self.entry(job, bonbon);
        let mut titles = vec![];
        // SAFETY: on the main thread, with indices the menu has.
        unsafe {
            for i in 0..menu.numberOfItems() {
                let item = menu.itemAtIndex(i).unwrap();
                if item.isEnabled() {
                    titles.push(item.title().to_string());
                    menu.performActionForItemAtIndex(i);
                }
            }
        }
        titles
    }
}
