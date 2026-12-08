//! macOS's Quick Look panel (`QLPreviewPanel`) shown inside the app, as Finder does: while
//! it is open, the arrow keys still move the selection and the panel follows it.
//!
//! The panel asks the responder chain for a controller; the app delegate's class is given
//! the three controller methods, and a small `FlyQuickLookSource` object feeds the panel
//! the files and passes it the arrow keys back.

use core_foundation::base::TCFType;
use core_foundation::string::CFString;
use std::ffi::{c_char, c_void, CString};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

type Id = *mut c_void;
type Sel = *mut c_void;

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn objc_allocateClassPair(superclass: Id, name: *const c_char, extra_bytes: usize) -> Id;
    fn objc_registerClassPair(cls: Id);
    fn class_addMethod(cls: Id, name: Sel, imp: *const c_void, types: *const c_char) -> i8;
    fn object_getClass(obj: Id) -> Id;
    fn sel_registerName(name: *const c_char) -> Sel;
    fn objc_msgSend();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

#[link(name = "Quartz", kind = "framework")]
unsafe extern "C" {}

fn sel(name: &str) -> Sel {
    let c_name = CString::new(name).unwrap();
    unsafe { sel_registerName(c_name.as_ptr()) }
}

fn class(name: &str) -> Id {
    let c_name = CString::new(name).unwrap();
    unsafe { objc_getClass(c_name.as_ptr()) }
}

/// An arrow key pressed while the panel had the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arrow {
    Up,
    Down,
    Left,
    Right,
}

// ---- shared state (AppKit calls back on the main thread) ---- //

/// The files the panel shows.
static ITEMS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
/// Arrow keys the panel passed on, for the app to apply to the selection.
static ARROWS: Mutex<Vec<Arrow>> = Mutex::new(Vec::new());
/// To wake the app when an arrow key arrives.
static CTX: OnceLock<egui::Context> = OnceLock::new();
/// The one `FlyQuickLookSource` object (an `Id`, kept as a number to be `Sync`).
static SOURCE: OnceLock<usize> = OnceLock::new();
/// The controller methods are on the app delegate's class.
static CONTROLLER_READY: AtomicBool = AtomicBool::new(false);
/// Numbers each request to show files; the panel remembers the one it shows.
static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);
static SHOWN_TOKEN: AtomicU64 = AtomicU64::new(0);
/// Whether ←/→ move the selection (Icons view) rather than stay with the panel.
static SIDE_KEYS: AtomicBool = AtomicBool::new(false);

/// Objective-C's BOOL: `bool` ("B") on Apple silicon, `signed char` ("c") on Intel.
#[cfg(target_arch = "aarch64")]
type ObjcBool = bool;
#[cfg(not(target_arch = "aarch64"))]
type ObjcBool = i8;
#[cfg(target_arch = "aarch64")]
const YES: ObjcBool = true;
#[cfg(not(target_arch = "aarch64"))]
const YES: ObjcBool = 1;
#[cfg(target_arch = "aarch64")]
const NO: ObjcBool = false;
#[cfg(not(target_arch = "aarch64"))]
const NO: ObjcBool = 0;
#[cfg(target_arch = "aarch64")]
const ACCEPTS_TYPES: &std::ffi::CStr = c"B@:@";
#[cfg(not(target_arch = "aarch64"))]
const ACCEPTS_TYPES: &std::ffi::CStr = c"c@:@";
#[cfg(target_arch = "aarch64")]
const HANDLE_EVENT_TYPES: &std::ffi::CStr = c"B@:@@";
#[cfg(not(target_arch = "aarch64"))]
const HANDLE_EVENT_TYPES: &std::ffi::CStr = c"c@:@@";

fn is_yes(value: ObjcBool) -> bool {
    value != NO
}

const KEY_DOWN: u64 = 10;
const KEY_LEFT: u16 = 123;
const KEY_RIGHT: u16 = 124;
const KEY_DOWN_ARROW: u16 = 125;
const KEY_UP_ARROW: u16 = 126;
const KEY_SPACE: u16 = 49;
const KEY_ESCAPE: u16 = 53;
const SHIFT_FLAG: u64 = 1 << 17;
const CONTROL_FLAG: u64 = 1 << 18;
const OPTION_FLAG: u64 = 1 << 19;
const COMMAND_FLAG: u64 = 1 << 20;

// ---- controller methods, added to the app delegate's class ---- //

unsafe extern "C" fn accepts_control(_this: Id, _sel: Sel, _panel: Id) -> ObjcBool {
    YES
}

unsafe extern "C" fn begin_control(_this: Id, _sel: Sel, panel: Id) {
    let Some(&source) = SOURCE.get() else { return };
    unsafe {
        let set: unsafe extern "C" fn(Id, Sel, Id) = std::mem::transmute(objc_msgSend as *const ());
        set(panel, sel("setDataSource:"), source as Id);
        set(panel, sel("setDelegate:"), source as Id);
    }
}

unsafe extern "C" fn end_control(_this: Id, _sel: Sel, panel: Id) {
    unsafe {
        let set: unsafe extern "C" fn(Id, Sel, Id) = std::mem::transmute(objc_msgSend as *const ());
        set(panel, sel("setDataSource:"), std::ptr::null_mut());
        set(panel, sel("setDelegate:"), std::ptr::null_mut());
    }
}

// ---- data source and delegate methods of FlyQuickLookSource ---- //

unsafe extern "C" fn item_count(_this: Id, _sel: Sel, _panel: Id) -> isize {
    ITEMS.lock().map(|items| items.len() as isize).unwrap_or(0)
}

unsafe extern "C" fn item_at(_this: Id, _sel: Sel, _panel: Id, index: isize) -> Id {
    let path = ITEMS.lock().ok().and_then(|items| usize::try_from(index).ok().and_then(|i| items.get(i).cloned()));
    let Some(path) = path else { return std::ptr::null_mut() };
    let text = CFString::new(&path.to_string_lossy());
    unsafe {
        let make_url: unsafe extern "C" fn(Id, Sel, Id) -> Id = std::mem::transmute(objc_msgSend as *const ());
        // autoreleased; the panel keeps what it needs
        make_url(class("NSURL"), sel("fileURLWithPath:"), text.as_concrete_TypeRef() as Id)
    }
}

unsafe extern "C" fn handle_event(_this: Id, _sel: Sel, panel: Id, event: Id) -> ObjcBool {
    unsafe {
        let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let send_u64: unsafe extern "C" fn(Id, Sel) -> u64 = std::mem::transmute(objc_msgSend as *const ());
        let send_u16: unsafe extern "C" fn(Id, Sel) -> u16 = std::mem::transmute(objc_msgSend as *const ());
        if event.is_null() || send_u64(event, sel("type")) != KEY_DOWN {
            return NO;
        }
        let key_code = send_u16(event, sel("keyCode"));
        let flags = send_u64(event, sel("modifierFlags"));
        let modified = flags & (SHIFT_FLAG | CONTROL_FLAG | OPTION_FLAG | COMMAND_FLAG) != 0;
        // ⌘Y by the character typed, whatever the keyboard layout
        let typed = send0(event, sel("charactersIgnoringModifiers"));
        let typed = if typed.is_null() { String::new() } else { CFString::wrap_under_get_rule(typed as _).to_string() };
        let command_y = flags & (SHIFT_FLAG | CONTROL_FLAG | OPTION_FLAG | COMMAND_FLAG) == COMMAND_FLAG && typed.eq_ignore_ascii_case("y");
        let single = ITEMS.lock().map(|items| items.len() <= 1).unwrap_or(true);
        let side_keys = single && SIDE_KEYS.load(Ordering::Relaxed);
        let arrow = match key_code {
            _ if modified => None,
            KEY_UP_ARROW => Some(Arrow::Up),
            KEY_DOWN_ARROW => Some(Arrow::Down),
            // otherwise left/right stay with the panel (several files, video, PDF pages)
            KEY_LEFT if side_keys => Some(Arrow::Left),
            KEY_RIGHT if side_keys => Some(Arrow::Right),
            _ => None,
        };
        if let Some(arrow) = arrow {
            if let Ok(mut arrows) = ARROWS.lock() {
                arrows.push(arrow);
            }
            if let Some(ctx) = CTX.get() {
                ctx.request_repaint();
            }
            return YES;
        }
        // Space and ⌘Y close it, as they opened it; so does Esc
        if ((key_code == KEY_SPACE || key_code == KEY_ESCAPE) && !modified) || command_y {
            let send1: unsafe extern "C" fn(Id, Sel, Id) = std::mem::transmute(objc_msgSend as *const ());
            send1(panel, sel("orderOut:"), std::ptr::null_mut());
            if let Some(ctx) = CTX.get() {
                ctx.request_repaint();
            }
            return YES;
        }
        NO
    }
}

/// Registers the controller methods and makes the data source. Tried again on each
/// show until the app has its delegate; false if Quick Look can't be used yet.
fn setup() -> bool {
    unsafe {
        let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
        if SOURCE.get().is_none() {
            let source_class = objc_allocateClassPair(class("NSObject"), c"FlyQuickLookSource".as_ptr(), 0);
            if source_class.is_null() {
                return false;
            }
            let added = [
                class_addMethod(source_class, sel("numberOfPreviewItemsInPreviewPanel:"), item_count as *const c_void, c"q@:@".as_ptr()),
                class_addMethod(source_class, sel("previewPanel:previewItemAtIndex:"), item_at as *const c_void, c"@@:@q".as_ptr()),
                class_addMethod(source_class, sel("previewPanel:handleEvent:"), handle_event as *const c_void, HANDLE_EVENT_TYPES.as_ptr()),
            ];
            objc_registerClassPair(source_class);
            if added.contains(&0) {
                return false;
            }
            // kept for the life of the app
            let source = send0(send0(source_class, sel("alloc")), sel("init"));
            let _ = SOURCE.set(source as usize);
        }
        if !CONTROLLER_READY.load(Ordering::Relaxed) {
            let app = send0(class("NSApplication"), sel("sharedApplication"));
            let delegate = if app.is_null() { std::ptr::null_mut() } else { send0(app, sel("delegate")) };
            if delegate.is_null() {
                return false;
            }
            let delegate_class = object_getClass(delegate);
            // a method the class already has counts as there
            class_addMethod(delegate_class, sel("acceptsPreviewPanelControl:"), accepts_control as *const c_void, ACCEPTS_TYPES.as_ptr());
            class_addMethod(delegate_class, sel("beginPreviewPanelControl:"), begin_control as *const c_void, c"v@:@".as_ptr());
            class_addMethod(delegate_class, sel("endPreviewPanelControl:"), end_control as *const c_void, c"v@:@".as_ptr());
            CONTROLLER_READY.store(true, Ordering::Relaxed);
        }
        true
    }
}

fn panel_if_made() -> Option<Id> {
    unsafe {
        let exists: unsafe extern "C" fn(Id, Sel) -> ObjcBool = std::mem::transmute(objc_msgSend as *const ());
        let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let panel_class = class("QLPreviewPanel");
        if panel_class.is_null() || !is_yes(exists(panel_class, sel("sharedPreviewPanelExists"))) {
            return None;
        }
        let panel = send0(panel_class, sel("sharedPreviewPanel"));
        (!panel.is_null()).then_some(panel)
    }
}

// ---- what the app calls (main thread only) ---- //

/// A new number for a request to show files.
pub fn next_token() -> u64 {
    NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)
}

/// The request whose files the panel shows (0 before the first).
pub fn shown_token() -> u64 {
    SHOWN_TOKEN.load(Ordering::Relaxed)
}

/// Whether ←/→ pressed in the panel move the selection (they do in Icons view).
pub fn set_side_keys(on: bool) {
    SIDE_KEYS.store(on, Ordering::Relaxed);
}

/// Whether the panel is on screen.
pub fn is_open() -> bool {
    let Some(panel) = panel_if_made() else { return false };
    unsafe {
        let visible: unsafe extern "C" fn(Id, Sel) -> ObjcBool = std::mem::transmute(objc_msgSend as *const ());
        is_yes(visible(panel, sel("isVisible")))
    }
}

/// Whether the app is the active one. AppKit hides the panel while it isn't, and shows it
/// again on coming back.
pub fn app_active() -> bool {
    unsafe {
        let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let active: unsafe extern "C" fn(Id, Sel) -> ObjcBool = std::mem::transmute(objc_msgSend as *const ());
        let app = send0(class("NSApplication"), sel("sharedApplication"));
        !app.is_null() && is_yes(active(app, sel("isActive")))
    }
}

/// Shows these files in the panel, opening it if needed; `token` is the request's number.
pub fn show(files: &[PathBuf], token: u64, ctx: &egui::Context) -> Result<(), String> {
    let _ = CTX.set(ctx.clone());
    if !setup() {
        return Err("Quick Look isn't available".into());
    }
    if let Ok(mut items) = ITEMS.lock() {
        *items = files.to_vec();
    }
    unsafe {
        let pool = objc_autoreleasePoolPush();
        let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let send_void: unsafe extern "C" fn(Id, Sel) = std::mem::transmute(objc_msgSend as *const ());
        let send1: unsafe extern "C" fn(Id, Sel, Id) = std::mem::transmute(objc_msgSend as *const ());
        let set_index: unsafe extern "C" fn(Id, Sel, isize) = std::mem::transmute(objc_msgSend as *const ());
        let panel_class = class("QLPreviewPanel");
        let panel = if panel_class.is_null() { std::ptr::null_mut() } else { send0(panel_class, sel("sharedPreviewPanel")) };
        let result = if panel.is_null() {
            Err("Quick Look isn't available".to_string())
        } else {
            let was_open = is_open();
            set_index(panel, sel("setCurrentPreviewItemIndex:"), 0);
            send_void(panel, sel("reloadData"));
            if !was_open {
                send1(panel, sel("makeKeyAndOrderFront:"), std::ptr::null_mut());
            }
            SHOWN_TOKEN.store(token, Ordering::Relaxed);
            Ok(())
        };
        objc_autoreleasePoolPop(pool);
        result
    }
}

/// Closes the panel if it is open.
pub fn close() {
    let Some(panel) = panel_if_made() else { return };
    unsafe {
        let send1: unsafe extern "C" fn(Id, Sel, Id) = std::mem::transmute(objc_msgSend as *const ());
        send1(panel, sel("orderOut:"), std::ptr::null_mut());
    }
}

/// The arrow keys pressed in the panel since the last call.
pub fn take_arrows() -> Vec<Arrow> {
    ARROWS.lock().map(|mut arrows| std::mem::take(&mut *arrows)).unwrap_or_default()
}
