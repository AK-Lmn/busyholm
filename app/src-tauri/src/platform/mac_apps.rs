//! macOS: from the process that ran a hook to the app it lives in, bringing that app forward, and hearing about a
//! click on a notice. None of it needs a permission: the process list gives parents only, and an app is opened the
//! way the Dock does it. Choosing a tab inside the app would need the right to control that app, which also lets a
//! program read what is on its screen, so Busyholm does not ask for it.
use std::ffi::{c_int, c_void};
use std::sync::{Arc, OnceLock};

use block2::Block;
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

fn describe(app: &AnyObject) -> Option<HostApp> {
    let pid: i32 = unsafe { msg_send![app, processIdentifier] };
    let name: Option<Retained<NSString>> = unsafe { msg_send![app, localizedName] };
    let name = name.map(|n| n.to_string()).filter(|n| !n.is_empty())?;
    Some(HostApp { pid: u32::try_from(pid).ok().filter(|p| *p != std::process::id())?, bundle: bundle_of(app), name })
}

/// Any thread. The app an agent runs in: the nearest app with a Dock icon above `parent`, or else (tmux and other
/// servers belong to no app) the running app whose identifier the agent inherited.
pub fn agent_app(parent: Option<u32>, bundle: Option<&str>) -> Option<HostApp> {
    autoreleasepool(|_| {
        let mut pid = parent;
        for _ in 0..MAX_DEPTH {
            let Some(p) = pid.filter(|p| *p > 1) else { break };
            if let Some(app) = app_with_pid(p).filter(|a| policy(a) == REGULAR) {
                return describe(&app);
            }
            pid = parent_of(p);
        }
        app_with_bundle(bundle?).filter(|a| policy(a) != PROHIBITED).and_then(|a| describe(&a))
    })
}

/// Main thread. Brings a running app forward, also from another Space or out of the Dock. False when it has quit;
/// it is never started.
pub fn bring_forward(host: &HostApp) -> bool {
    autoreleasepool(|_| unsafe {
        let same = app_with_pid(host.pid).filter(|a| bundle_of(a) == host.bundle);
        let Some(app) = same.or_else(|| app_with_bundle(host.bundle.as_deref()?)) else { return false };
        // A request to activate from an app in the background may be ignored since macOS 14. Opening the running
        // app is what the Dock does, and it also brings back a minimised window.
        let _: Bool = msg_send![&*app, activateWithOptions: 0usize];
        let url: Option<Retained<AnyObject>> = msg_send![&*app, bundleURL];
        let (Some(url), Some(ws), Some(cfg)) = (url, AnyClass::get(c"NSWorkspace"), AnyClass::get(c"NSWorkspaceOpenConfiguration")) else { return true };
        let shared: Option<Retained<AnyObject>> = msg_send![ws, sharedWorkspace];
        let cfg: Option<Retained<AnyObject>> = msg_send![cfg, configuration];
        if let (Some(shared), Some(cfg)) = (shared, cfg) {
            let done: Option<&Block<dyn Fn(*mut AnyObject, *mut AnyObject)>> = None;
            let _: () = msg_send![&*shared, openApplicationAtURL: &*url, configuration: &*cfg, completionHandler: done];
        }
        true
    })
}

type OnClick = Arc<dyn Fn(String) + Send + Sync>;
static ON_CLICK: OnceLock<OnClick> = OnceLock::new();

/// The notification library's delegate class, and what it calls when a notice is clicked.
const DELEGATE: &std::ffi::CStr = c"NotificationCenterDelegate";

extern "C-unwind" fn activated(this: *mut AnyObject, _sel: Sel, center: *mut AnyObject, notice: *mut AnyObject) {
    unsafe {
        if let (Some(handler), false) = (ON_CLICK.get(), notice.is_null()) {
            let title: Option<Retained<NSString>> = msg_send![&*notice, title];
            if let Some(title) = title {
                handler(title.to_string());
            }
        }
        if let Some(sup) = AnyClass::get(DELEGATE) {
            let _: () = msg_send![super(this, sup), userNotificationCenter: center, didActivateNotification: notice];
        }
    }
}

/// Main thread. Calls `handler` with the title of every notice of this app that is clicked. False while the library
/// has not set up its delegate yet, which it does with the first notice.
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
    fn a_clicked_notice_is_heard_and_still_reaches_the_library() {
        static LIBRARY: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        extern "C-unwind" fn theirs(_: *mut AnyObject, _: Sel, _: *mut AnyObject, _: *mut AnyObject) {
            LIBRARY.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        let object = AnyClass::get(c"NSObject").unwrap();
        // The real class is linked in; without it a stand-in with the same name does.
        let real = AnyClass::get(DELEGATE).is_some();
        if !real {
            let mut b = ClassBuilder::new(DELEGATE, object).unwrap();
            unsafe { b.add_method(sel!(userNotificationCenter:didActivateNotification:), theirs as extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject, *mut AnyObject)) };
            b.register();
        }
        let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = heard.clone();
        let _ = ON_CLICK.set(Arc::new(move |t| sink.lock().unwrap().push(t)));
        unsafe {
            let delegate: Retained<AnyObject> = msg_send![AnyClass::get(DELEGATE).unwrap(), new];
            assert!(listen_in(&delegate) && listen_in(&delegate));
            let notice: Retained<AnyObject> = msg_send![AnyClass::get(c"NSUserNotification").unwrap(), new];
            let _: () = msg_send![&*notice, setTitle: &*NSString::from_str("Codex needs you")];
            let none: *mut AnyObject = std::ptr::null_mut();
            let _: () = msg_send![&*delegate, userNotificationCenter: none, didActivateNotification: &*notice];
        }
        assert_eq!(*heard.lock().unwrap(), ["Codex needs you"]);
        assert!(real || LIBRARY.load(std::sync::atomic::Ordering::SeqCst) == 1);
    }
}
