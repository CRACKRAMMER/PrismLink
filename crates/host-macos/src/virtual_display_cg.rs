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
            next_id: AtomicU32::new(1),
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

            let set_u32: extern "C" fn(*mut c_void, *mut c_void, u32) =
                std::mem::transmute(objc_msgSend as *const ());
            set_u32(
                desc,
                sel_registerName(c"setMaxPixelsWide:".as_ptr()),
                spec.width,
            );
            set_u32(
                desc,
                sel_registerName(c"setMaxPixelsHigh:".as_ptr()),
                spec.height,
            );
            set_u32(desc, sel_registerName(c"setVendorID:".as_ptr()), 0x5052);
            set_u32(desc, sel_registerName(c"setProductID:".as_ptr()), 0x4C4B);

            let init_desc_sel = sel_registerName(c"initWithDescriptor:".as_ptr());
            let send_ptr: extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void =
                std::mem::transmute(objc_msgSend as *const ());
            let virtual_display = send_ptr(send0(disp_cls, alloc_sel), init_desc_sel, desc);

            // Release temporary descriptor
            let release_sel = sel_registerName(c"release".as_ptr());
            let release_fn: extern "C" fn(*mut c_void, *mut c_void) =
                std::mem::transmute(objc_msgSend as *const ());
            release_fn(desc, release_sel);

            if virtual_display.is_null() {
                return Err(HostError::Capture(
                    "CGVirtualDisplay initWithDescriptor returned nil".into(),
                ));
            }

            // Apply initial virtual mode
            let mode_alloc = send0(mode_cls, alloc_sel);
            let init_mode_sel = sel_registerName(c"initWithWidth:height:refreshRate:".as_ptr());
            let init_mode_fn: extern "C" fn(
                *mut c_void,
                *mut c_void,
                u32,
                u32,
                f64,
            ) -> *mut c_void = std::mem::transmute(objc_msgSend as *const ());
            let refresh_hz = f64::from(spec.refresh_mhz) / 1000.0;
            let mode = init_mode_fn(
                mode_alloc,
                init_mode_sel,
                spec.width,
                spec.height,
                refresh_hz,
            );
            if !mode.is_null() {
                let ns_array_cls = objc_getClass(c"NSArray".as_ptr());
                let arr_sel = sel_registerName(c"arrayWithObject:".as_ptr());
                let modes_arr = send_ptr(ns_array_cls, arr_sel, mode);
                let settings = send0(send0(settings_cls, alloc_sel), init_sel);
                let set_modes_sel = sel_registerName(c"setModes:".as_ptr());
                let _ = send_ptr(settings, set_modes_sel, modes_arr);
                let apply_sel = sel_registerName(c"applySettings:".as_ptr());
                let _ = send_ptr(virtual_display, apply_sel, settings);
                release_fn(settings, release_sel);
                release_fn(mode, release_sel);
            }

            let display_id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let _name_c = CString::new(format!("PrismLink-CGVD-{display_id}")).ok();
            self.active
                .lock()
                .unwrap()
                .insert(display_id, OwnedObjcPtr(virtual_display));

            info!(
                display_id,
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
        if let Some(removed) = self.active.lock().unwrap().remove(&display_id) {
            drop(removed);
            info!(display_id, "Destroyed macOS CGVirtualDisplay");
        }
        Ok(())
    }
}
