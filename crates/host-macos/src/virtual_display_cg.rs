#![cfg(target_os = "macos")]

use std::collections::HashMap;
use std::ffi::{CString, c_char, c_void};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use prismlink_host_core::{
    CreatedVirtualDisplay, HostError, VirtualDisplayBackend, VirtualDisplaySpec,
};
use prismlink_media_common::DisplayInfo;
use tracing::info;

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_msgSend();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

unsafe extern "C" {
    fn dispatch_queue_create(label: *const c_char, attr: *const c_void) -> *mut c_void;
    fn dispatch_release(object: *mut c_void);
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ObjCCgSize {
    width: f64,
    height: f64,
}

struct AutoreleasePoolGuard(*mut c_void);
impl AutoreleasePoolGuard {
    unsafe fn new() -> Self {
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}
impl Drop for AutoreleasePoolGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { objc_autoreleasePoolPop(self.0) };
        }
    }
}

struct OwnedObjcPtr(*mut c_void);
unsafe impl Send for OwnedObjcPtr {}

impl Drop for OwnedObjcPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let sel = sel_registerName(c"release".as_ptr());
                let send: extern "C" fn(*mut c_void, *mut c_void) =
                    std::mem::transmute(objc_msgSend as *const ());
                send(self.0, sel);
            }
        }
    }
}

/// macOS CoreGraphics `CGVirtualDisplay` backend (macOS 12.3+, zero kernel extensions).
pub struct MacOsCgVirtualDisplayBackend {
    next_id: AtomicU32,
    active: Mutex<HashMap<u32, OwnedObjcPtr>>,
}

impl MacOsCgVirtualDisplayBackend {
    pub fn new() -> Self {
        Self {
            next_id: AtomicU32::new(0),
            active: Mutex::new(HashMap::new()),
        }
    }
}

impl Default for MacOsCgVirtualDisplayBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl VirtualDisplayBackend for MacOsCgVirtualDisplayBackend {
    fn is_supported(&self) -> bool {
        unsafe { !objc_getClass(c"CGVirtualDisplay".as_ptr()).is_null() }
    }

    fn create_virtual_display(
        &self,
        spec: VirtualDisplaySpec,
    ) -> Result<CreatedVirtualDisplay, HostError> {
        unsafe {
            let _pool = AutoreleasePoolGuard::new();
            let desc_cls = objc_getClass(c"CGVirtualDisplayDescriptor".as_ptr());
            let disp_cls = objc_getClass(c"CGVirtualDisplay".as_ptr());
            let settings_cls = objc_getClass(c"CGVirtualDisplaySettings".as_ptr());
            let mode_cls = objc_getClass(c"CGVirtualDisplayMode".as_ptr());
            if desc_cls.is_null()
                || disp_cls.is_null()
                || settings_cls.is_null()
                || mode_cls.is_null()
            {
                return Err(HostError::Unsupported(
                    "CoreGraphics CGVirtualDisplay classes unavailable on this macOS version"
                        .into(),
                ));
            }

            let alloc_sel = sel_registerName(c"alloc".as_ptr());
            let init_sel = sel_registerName(c"init".as_ptr());
            let send0: extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
                std::mem::transmute(objc_msgSend as *const ());

            let desc = send0(send0(desc_cls, alloc_sel), init_sel);
            if desc.is_null() {
                return Err(HostError::Capture(
                    "failed to allocate CGVirtualDisplayDescriptor".into(),
                ));
            }

            // `maxPixelsWide`/`maxPixelsHigh` take 64-bit `NSUInteger` (`usize`), while
            // `vendorID`/`productID` take 32-bit `uint32_t` (R2-M8 ABI alignment).
            let set_usize: extern "C" fn(*mut c_void, *mut c_void, usize) =
                std::mem::transmute(objc_msgSend as *const ());
            let set_u32: extern "C" fn(*mut c_void, *mut c_void, u32) =
                std::mem::transmute(objc_msgSend as *const ());
            let set_ptr: extern "C" fn(*mut c_void, *mut c_void, *mut c_void) =
                std::mem::transmute(objc_msgSend as *const ());
            let set_size: extern "C" fn(*mut c_void, *mut c_void, ObjCCgSize) =
                std::mem::transmute(objc_msgSend as *const ());
            set_usize(
                desc,
                sel_registerName(c"setMaxPixelsWide:".as_ptr()),
                spec.width as usize,
            );
            set_usize(
                desc,
                sel_registerName(c"setMaxPixelsHigh:".as_ptr()),
                spec.height as usize,
            );
            set_u32(desc, sel_registerName(c"setVendorID:".as_ptr()), 0x5052);
            set_u32(desc, sel_registerName(c"setProductID:".as_ptr()), 0x4C4B);
            set_size(
                desc,
                sel_registerName(c"setSizeInMillimeters:".as_ptr()),
                ObjCCgSize {
                    width: 597.0,
                    height: 336.0,
                },
            );
            let disp_name_c = CString::new(format!(
                "PrismLink Virtual Display {}x{}",
                spec.width, spec.height
            ))
            .unwrap_or_else(|_| CString::new("PrismLink Virtual Display").unwrap());
            let ns_str_cls = objc_getClass(c"NSString".as_ptr());
            let str_utf8_fn: extern "C" fn(*mut c_void, *mut c_void, *const c_char) -> *mut c_void =
                std::mem::transmute(objc_msgSend as *const ());
            if !ns_str_cls.is_null() {
                let ns_name = str_utf8_fn(
                    ns_str_cls,
                    sel_registerName(c"stringWithUTF8String:".as_ptr()),
                    disp_name_c.as_ptr(),
                );
                if !ns_name.is_null() {
                    set_ptr(desc, sel_registerName(c"setName:".as_ptr()), ns_name);
                }
            }
            let disp_q =
                dispatch_queue_create(c"com.crackrammer.prismlink.cgvd".as_ptr(), std::ptr::null());
            if !disp_q.is_null() {
                set_ptr(desc, sel_registerName(c"setQueue:".as_ptr()), disp_q);
            }

            let init_desc_sel = sel_registerName(c"initWithDescriptor:".as_ptr());
            let send_ptr: extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void =
                std::mem::transmute(objc_msgSend as *const ());
            let virtual_display = send_ptr(send0(disp_cls, alloc_sel), init_desc_sel, desc);

            // Release temporary descriptor & serial queue
            let release_sel = sel_registerName(c"release".as_ptr());
            let release_fn: extern "C" fn(*mut c_void, *mut c_void) =
                std::mem::transmute(objc_msgSend as *const ());
            release_fn(desc, release_sel);
            if !disp_q.is_null() {
                dispatch_release(disp_q);
            }

            if virtual_display.is_null() {
                return Err(HostError::Capture(
                    "CGVirtualDisplay initWithDescriptor returned nil".into(),
                ));
            }

            // Apply initial virtual mode (`initWithWidth:height:refreshRate:` takes NSUInteger/usize)
            let mode_alloc = send0(mode_cls, alloc_sel);
            let init_mode_sel = sel_registerName(c"initWithWidth:height:refreshRate:".as_ptr());
            let init_mode_fn: extern "C" fn(
                *mut c_void,
                *mut c_void,
                usize,
                usize,
                f64,
            ) -> *mut c_void = std::mem::transmute(objc_msgSend as *const ());
            let refresh_hz = f64::from(spec.refresh_mhz) / 1000.0;
            let mode = init_mode_fn(
                mode_alloc,
                init_mode_sel,
                spec.width as usize,
                spec.height as usize,
                refresh_hz,
            );
            if !mode.is_null() {
                let ns_array_cls = objc_getClass(c"NSArray".as_ptr());
                let arr_sel = sel_registerName(c"arrayWithObject:".as_ptr());
                let modes_arr = if !ns_array_cls.is_null() {
                    send_ptr(ns_array_cls, arr_sel, mode)
                } else {
                    std::ptr::null_mut()
                };
                let settings = send0(send0(settings_cls, alloc_sel), init_sel);
                if !modes_arr.is_null() && !settings.is_null() {
                    let send_bool_ptr: extern "C" fn(
                        *mut c_void,
                        *mut c_void,
                        *mut c_void,
                    ) -> bool = std::mem::transmute(objc_msgSend as *const ());
                    let set_modes_sel = sel_registerName(c"setModes:".as_ptr());
                    set_ptr(settings, set_modes_sel, modes_arr);
                    let apply_sel = sel_registerName(c"applySettings:".as_ptr());
                    let _ = send_bool_ptr(virtual_display, apply_sel, settings);
                }
                if !settings.is_null() {
                    release_fn(settings, release_sel);
                }
                release_fn(mode, release_sel);
            }

            let get_display_id: extern "C" fn(*mut c_void, *mut c_void) -> u32 =
                std::mem::transmute(objc_msgSend as *const ());
            let cg_display_id =
                get_display_id(virtual_display, sel_registerName(c"displayID".as_ptr()));
            // Allocate a compact logical display ID in 100..250 so it never collides with
            // physical display indices (0..99) and never truncates in the 1-byte `AbsoluteMouse` wire field.
            let display_id = 100 + (self.next_id.fetch_add(1, Ordering::Relaxed) % 150);
            crate::pipeline_sck_vt::register_virtual_cg_display(display_id, cg_display_id);
            let _name_c = CString::new(format!("PrismLink-CGVD-{display_id}")).ok();
            self.active
                .lock()
                .unwrap()
                .insert(display_id, OwnedObjcPtr(virtual_display));

            info!(
                display_id,
                cg_display_id,
                width = spec.width,
                height = spec.height,
                refresh_hz,
                "Created macOS CoreGraphics CGVirtualDisplay"
            );

            Ok(CreatedVirtualDisplay {
                display: DisplayInfo {
                    display_id,
                    name: format!("PrismLink-CGVD-{display_id}"),
                    width: spec.width,
                    height: spec.height,
                    refresh_mhz: spec.refresh_mhz,
                    hdr_capable: spec.hdr,
                    primary: false,
                    virtual_display: true,
                },
                override_video_factory: None,
            })
        }
    }

    fn destroy_virtual_display(&self, display_id: u32) -> Result<(), HostError> {
        crate::pipeline_sck_vt::unregister_virtual_cg_display(display_id);
        if let Some(removed) = self.active.lock().unwrap().remove(&display_id) {
            drop(removed);
            info!(display_id, "Destroyed macOS CGVirtualDisplay");
        }
        Ok(())
    }
}
