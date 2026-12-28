//! macOS: from the process that ran a hook to the app it lives in, bringing that app forward, and hearing about a
//! click on a notice. None of it needs a permission: the process list gives parents only, and a running process may
//! be asked to come to the front. Choosing a tab inside the app, or taking its window out of the Dock, would need the
//! right to control that app, which also lets a program read what is on its screen, so Busyholm does not ask for it.
use std::ffi::{c_char, c_int, c_void};
use std::sync::{Arc, OnceLock};

use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool, ClassBuilder, Sel};
use objc2::{msg_send, sel};
use objc2_foundation::NSString;

use crate::agent_apps::HostApp;

/// NSApplicationActivationPolicyRegular: an app with a Dock icon. An editor's helper processes are not.
const REGULAR: isize = 0;
/// NSApplicationActivationPolicyProhibited: never has a window.
const PROHIBITED: isize = 2;
/// A shell inside a shell inside an editor is about ten levels deep.
const MAX_DEPTH: usize = 32;

/// `struct proc_bsdshortinfo` of <sys/proc_info.h>. Unlike the long form it is also given for `login`, which runs
/// as root between Terminal and the shell.
#[repr(C)]
#[derive(Default)]
struct ShortInfo {
    pid: u32,
    parent: u32,
    group: u32,
    status: u32,
    comm: [u8; 16],
    flags: u32,
    ids: [u32; 6],
    reserved: u32,
}
const PROC_PIDT_SHORTBSDINFO: c_int = 13;
extern "C" {
    fn proc_pidinfo(pid: c_int, flavor: c_int, arg: u64, buffer: *mut c_void, size: c_int) -> c_int;
}

fn parent_of(pid: u32) -> Option<u32> {
    let mut info = ShortInfo::default();
    let size = std::mem::size_of::<ShortInfo>() as c_int;
    let got = unsafe { proc_pidinfo(pid as c_int, PROC_PIDT_SHORTBSDINFO, 0, &mut info as *mut _ as *mut c_void, size) };
    (got == size && info.pid == pid).then_some(info.parent)
}

fn app_with_pid(pid: u32) -> Option<Retained<AnyObject>> {
    let cls = AnyClass::get(c"NSRunningApplication")?;
    unsafe { msg_send![cls, runningApplicationWithProcessIdentifier: pid as i32] }
}

fn app_with_bundle(bundle: &str) -> Option<Retained<AnyObject>> {
    let cls = AnyClass::get(c"NSRunningApplication")?;
    unsafe {
        let found: Option<Retained<AnyObject>> = msg_send![cls, runningApplicationsWithBundleIdentifier: &*NSString::from_str(bundle)];
        msg_send![&*found?, firstObject]
    }
}

fn policy(app: &AnyObject) -> isize {
    unsafe { msg_send![app, activationPolicy] }
}

fn bundle_of(app: &AnyObject) -> Option<String> {
    let id: Option<Retained<NSString>> = unsafe { msg_send![app, bundleIdentifier] };
    id.map(|s| s.to_string())
}

fn name_of(app: &AnyObject) -> Option<String> {
    let name: Option<Retained<NSString>> = unsafe { msg_send![app, localizedName] };
    name.map(|n| n.to_string()).filter(|n| !n.is_empty())
}

fn describe(app: &AnyObject) -> Option<HostApp> {
    let pid: i32 = unsafe { msg_send![app, processIdentifier] };
    let name = name_of(app)?;
    Some(HostApp { pid: u32::try_from(pid).ok().filter(|p| *p != std::process::id())?, bundle: bundle_of(app), name })
}

/// The first of `start` and the processes above it that is an app with a Dock icon.
fn nearest<T>(start: Option<u32>, app: impl Fn(u32) -> Option<(isize, T)>, parent: impl Fn(u32) -> Option<u32>) -> Option<T> {
    let mut pid = start;
    for _ in 0..MAX_DEPTH {
        let p = pid.filter(|p| *p > 1)?;
        if let Some((REGULAR, found)) = app(p) {
            return Some(found);
        }
        pid = parent(p);
    }
    None
}

/// Any thread. The app an agent runs in: the nearest app with a Dock icon above `parent`, or else (tmux and other
/// servers belong to no app) the running app whose identifier the agent inherited.
pub fn agent_app(parent: Option<u32>, bundle: Option<&str>) -> Option<HostApp> {
    autoreleasepool(|_| {
        nearest(parent, |p| app_with_pid(p).map(|a| (policy(&a), a)), parent_of)
            .or_else(|| app_with_bundle(bundle?).filter(|a| policy(a) != PROHIBITED))
            .and_then(|a| describe(&a))
    })
}

/// Is this running app still the one `host` was? A process number is used again after its process has ended.
fn is_host(app: &AnyObject, host: &HostApp) -> bool {
    bundle_of(app) == host.bundle && (host.bundle.is_some() || name_of(app).as_ref() == Some(&host.name))
}

/// Main thread. Brings a running app forward: the very process, also when a second copy of the app runs. False when
/// it has quit; nothing is ever started.
pub fn bring_forward(host: &HostApp) -> bool {
    autoreleasepool(|_| {
        let same = app_with_pid(host.pid).filter(|a| is_host(a, host));
        let Some(app) = same.or_else(|| app_with_bundle(host.bundle.as_deref()?)) else { return false };
        // From the panel or the details window Busyholm is the active app, and since macOS 14 it has to give way.
        let us: Option<Retained<AnyObject>> = AnyClass::get(c"NSApplication").and_then(|c| unsafe { msg_send![c, sharedApplication] });
        if let Some(us) = us {
            let gives_way: Bool = unsafe { msg_send![&*us, respondsToSelector: sel!(yieldActivationToApplication:)] };
            if gives_way.as_bool() {
                let _: () = unsafe { msg_send![&*us, yieldActivationToApplication: &*app] };
            }
        }
        forward(&app)
    })
}

/// Only requests to a process that runs. Opening the app the way the Dock does it (`NSWorkspace`) would also bring a
/// window back out of the Dock, but it starts the app when that has quit a moment before, runs a program without a
/// bundle once more in Terminal, and may pick another copy of the app.
fn forward(app: &AnyObject) -> bool {
    /// NSApplicationActivateAllWindows, as a click in the Dock does.
    const ALL_WINDOWS: usize = 1;
    unsafe {
        let ended: Bool = msg_send![app, isTerminated];
        if ended.as_bool() {
            return false;
        }
        let _: Bool = msg_send![app, unhide];
        // macOS may ignore this one from an app in the background, so the older call follows.
        let _: Bool = msg_send![app, activateWithOptions: ALL_WINDOWS];
        let pid: i32 = msg_send![app, processIdentifier];
        set_front(pid);
    }
    true
}

/// `SetFrontProcess` of the Process Manager: a user's click may bring any running process forward. It is old, so it
/// is looked up at run time; without it the request above stands alone.
fn set_front(pid: i32) {
    #[repr(C)]
    struct Serial(u32, u32);
    extern "C" {
        fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    }
    const EVERY_IMAGE: *mut c_void = -2isize as *mut c_void;
    unsafe {
        let (find, front) = (dlsym(EVERY_IMAGE, c"GetProcessForPID".as_ptr()), dlsym(EVERY_IMAGE, c"SetFrontProcess".as_ptr()));
        if find.is_null() || front.is_null() {
            return;
        }
        let find: extern "C" fn(i32, *mut Serial) -> i32 = std::mem::transmute(find);
        let front: extern "C" fn(*const Serial) -> i16 = std::mem::transmute(front);
        let mut serial = Serial(0, 0);
        if find(pid, &mut serial) == 0 {
            front(&serial);
        }
    }
}

type OnClick = Arc<dyn Fn(String, Option<f64>) + Send + Sync>;
static ON_CLICK: OnceLock<OnClick> = OnceLock::new();

/// The notification library's delegate class, and what it calls when a notice is clicked.
const DELEGATE: &std::ffi::CStr = c"NotificationCenterDelegate";

extern "C-unwind" fn activated(this: *mut AnyObject, _sel: Sel, center: *mut AnyObject, notice: *mut AnyObject) {
    unsafe {
        if let (Some(handler), false) = (ON_CLICK.get(), notice.is_null()) {
            let title: Option<Retained<NSString>> = msg_send![&*notice, title];
            let delivered: Option<Retained<AnyObject>> = msg_send![&*notice, actualDeliveryDate];
            if let Some(title) = title {
                handler(title.to_string(), delivered.map(|d| msg_send![&*d, timeIntervalSince1970]));
            }
        }
        if let Some(sup) = AnyClass::get(DELEGATE) {
            let _: () = msg_send![super(this, sup), userNotificationCenter: center, didActivateNotification: notice];
        }
    }
}

/// Main thread. Calls `handler` with the title of every notice of this app that is clicked, and when it was delivered
/// (seconds since 1970). False while the library has not set up its delegate yet, which it does with the first notice.
///
/// The library can report clicks itself, but then it asks twice a second whether each unread notice is still there,
/// for as long as that is. Its delegate hears about the click anyway, so this only listens in.
pub fn on_notice_click(handler: OnClick) -> bool {
    let _ = ON_CLICK.set(handler);
    let Some(cls) = AnyClass::get(c"NSUserNotificationCenter") else { return false };
    unsafe {
        let center: Option<Retained<AnyObject>> = msg_send![cls, defaultUserNotificationCenter];
        let Some(center) = center else { return false };
        let delegate: Option<Retained<AnyObject>> = msg_send![&*center, delegate];
        delegate.is_some_and(|d| listen_in(&d))
    }
}

fn listen_in(delegate: &AnyObject) -> bool {
    static CLS: OnceLock<Option<usize>> = OnceLock::new();
    let Some(theirs) = AnyClass::get(DELEGATE) else { return false };
    let ours = CLS.get_or_init(|| {
        let mut b = ClassBuilder::new(c"BusyholmNoticeDelegate", theirs)?;
        unsafe {
            b.add_method(sel!(userNotificationCenter:didActivateNotification:), activated as extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject, *mut AnyObject));
        }
        Some(b.register() as *const AnyClass as usize)
    });
    let Some(ours) = ours.map(|p| unsafe { &*(p as *const AnyClass) }) else { return false };
    if delegate.class() == theirs {
        // The subclass adds no storage, so the object fits.
        unsafe { AnyObject::set_class(delegate, ours) };
    }
    delegate.class() == ours
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn the_parent_of_a_process_is_found_also_when_root_owns_it() {
        assert_eq!(parent_of(std::process::id()), Some(std::os::unix::process::parent_id()));
        // launchd's own children run as root; every process leads up to launchd
        let mut pid = std::process::id();
        for _ in 0..MAX_DEPTH {
            if pid == 1 {
                break;
            }
            pid = parent_of(pid).expect("a parent for every ancestor");
        }
        assert_eq!(pid, 1);
        assert_eq!(parent_of(i32::MAX as u32), None);
    }

    #[test]
    fn a_process_outside_every_app_leads_nowhere() {
        assert_eq!(agent_app(Some(1), None), None);
        assert_eq!(agent_app(None, Some("test.busyholm.no-such-app")), None);
        assert!(!bring_forward(&HostApp { pid: i32::MAX as u32, bundle: Some("test.busyholm.no-such-app".into()), name: "Gone".into() }));
    }

    #[test]
    fn a_helper_without_a_dock_icon_is_passed_over() {
        // 40 the shell, 30 an editor's helper app, 20 the editor, 10 another app that opened it
        let app = |p: u32| match p {
            30 => Some((1, "Editor Helper")),
            20 => Some((REGULAR, "Editor")),
            10 => Some((REGULAR, "Launcher")),
            _ => None,
        };
        let parent = |p: u32| (p > 10).then(|| p - 10);
        assert_eq!(nearest(Some(40), app, parent), Some("Editor"));
        assert_eq!(nearest(Some(9), app, parent), None);
        assert_eq!(nearest(None, app, parent), None);
        assert_eq!(nearest(Some(50), |_| None::<(isize, ())>, Some), None, "a loop ends");
    }

    static ACTIVATED: AtomicUsize = AtomicUsize::new(0);
    static OPENED: AtomicUsize = AtomicUsize::new(0);

    /// A click may only speak to a process that runs. Every way `NSWorkspace` has to open something is replaced by a
    /// counter here, so a call that could start a program shows, whatever the state of the app.
    #[test]
    fn going_to_an_app_never_opens_anything() {
        extern "C-unwind" fn pid(_: *mut AnyObject, _: Sel) -> i32 {
            i32::MAX
        }
        extern "C-unwind" fn ended(_: *mut AnyObject, _: Sel) -> Bool {
            Bool::new(ACTIVATED.load(Ordering::SeqCst) > 0)
        }
        extern "C-unwind" fn yes(_: *mut AnyObject, _: Sel) -> Bool {
            Bool::YES
        }
        extern "C-unwind" fn activate(_: *mut AnyObject, _: Sel, _: usize) -> Bool {
            ACTIVATED.fetch_add(1, Ordering::SeqCst);
            Bool::YES
        }
        extern "C-unwind" fn url(_: *mut AnyObject, _: Sel) -> *mut AnyObject {
            let path = NSString::from_str("/nowhere/Gone.app");
            unsafe { msg_send![AnyClass::get(c"NSURL").unwrap(), fileURLWithPath: &*path] }
        }
        extern "C-unwind" fn open3(_: *mut AnyObject, _: Sel, _: *mut AnyObject, _: *mut AnyObject, _: *mut AnyObject) {
            OPENED.fetch_add(1, Ordering::SeqCst);
        }
        extern "C-unwind" fn open1(_: *mut AnyObject, _: Sel, _: *mut AnyObject) -> Bool {
            OPENED.fetch_add(1, Ordering::SeqCst);
            Bool::YES
        }
        let mut b = ClassBuilder::new(c"BusyholmTestApp", AnyClass::get(c"NSObject").unwrap()).unwrap();
        unsafe {
            b.add_method(sel!(processIdentifier), pid as extern "C-unwind" fn(_, _) -> _);
            b.add_method(sel!(isTerminated), ended as extern "C-unwind" fn(_, _) -> _);
            b.add_method(sel!(unhide), yes as extern "C-unwind" fn(_, _) -> _);
            b.add_method(sel!(activateWithOptions:), activate as extern "C-unwind" fn(_, _, _) -> _);
            b.add_method(sel!(bundleURL), url as extern "C-unwind" fn(_, _) -> _);
            let workspace = AnyClass::get(c"NSWorkspace").unwrap();
            for (name, to) in [
                (sel!(openApplicationAtURL:configuration:completionHandler:), open3 as *const c_void),
                (sel!(openURL:configuration:completionHandler:), open3 as *const c_void),
                (sel!(openURL:), open1 as *const c_void),
            ] {
                workspace.instance_method(name).unwrap().set_implementation(std::mem::transmute::<*const c_void, objc2::runtime::Imp>(to));
            }
            let shared: Retained<AnyObject> = msg_send![workspace, sharedWorkspace];
            let none: *mut AnyObject = std::ptr::null_mut();
            let _: Bool = msg_send![&*shared, openURL: none];
            assert_eq!(OPENED.swap(0, Ordering::SeqCst), 1, "the counter counts");

            let app: Retained<AnyObject> = msg_send![b.register(), new];
            assert!(forward(&app));
            assert!(!forward(&app), "it has ended since");
        }
        assert_eq!((ACTIVATED.load(Ordering::SeqCst), OPENED.load(Ordering::SeqCst)), (1, 0));
    }

    #[test]
    fn a_clicked_notice_is_heard_and_still_reaches_the_library() {
        static CLEARED: AtomicUsize = AtomicUsize::new(0);
        extern "C-unwind" fn clear(_: *mut AnyObject, _: Sel, _: *mut AnyObject) {
            CLEARED.fetch_add(1, Ordering::SeqCst);
        }
        assert!(AnyClass::get(DELEGATE).is_some(), "the notification library is linked in");
        let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = heard.clone();
        let _ = ON_CLICK.set(Arc::new(move |t, at| sink.lock().unwrap().push((t, at))));
        let mut b = ClassBuilder::new(c"BusyholmTestCenter", AnyClass::get(c"NSObject").unwrap()).unwrap();
        unsafe {
            b.add_method(sel!(removeDeliveredNotification:), clear as extern "C-unwind" fn(_, _, _));
            let center: Retained<AnyObject> = msg_send![b.register(), new];
            let delegate: Retained<AnyObject> = msg_send![AnyClass::get(DELEGATE).unwrap(), new];
            assert!(listen_in(&delegate) && listen_in(&delegate));
            let notice: Retained<AnyObject> = msg_send![AnyClass::get(c"NSUserNotification").unwrap(), new];
            let _: () = msg_send![&*notice, setTitle: &*NSString::from_str("Codex needs you")];
            let _: () = msg_send![&*delegate, userNotificationCenter: &*center, didActivateNotification: &*notice];
        }
        assert_eq!(*heard.lock().unwrap(), [("Codex needs you".to_string(), None)]);
        assert_eq!(CLEARED.load(Ordering::SeqCst), 1, "the library takes a clicked notice off the list");
    }
}
