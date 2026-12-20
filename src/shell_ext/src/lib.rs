#[cfg(windows)]
pub mod com;
#[cfg(test)]
mod controls_tests;
#[cfg(windows)]
mod icon;
pub mod paths;
#[cfg(any(windows, test))]
mod query;
pub mod settings;

#[cfg(all(windows, test))]
mod tests {
    use super::com::{DllCanUnloadNow, DllGetClassObject, Guid, CLSID_SHELL_EXT};
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::atomic::{AtomicU32, Ordering};

    type Ptr = *mut c_void;
    type Hresult = i32;

    const IID_IUNKNOWN: Guid = Guid(0, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
    const IID_ICLASS_FACTORY: Guid = Guid(1, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
    const IID_ISHELL_EXT_INIT: Guid = Guid(0x0002_14E8, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
    const IID_ICONTEXT_MENU: Guid = Guid(0x0002_14E4, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);

    #[repr(C)]
    struct FormatEtc {
        cf_format: u16,
        ptd: Ptr,
        dw_aspect: u32,
        lindex: i32,
        tymed: u32,
    }

    #[repr(C)]
    struct StgMedium {
        tymed: u32,
        union_ptr: Ptr,
        p_unk_for_release: Ptr,
    }

    #[repr(C)]
    struct MockDataObjVtbl {
        query_interface: unsafe extern "system" fn(Ptr, *const Guid, *mut Ptr) -> Hresult,
        add_ref: unsafe extern "system" fn(Ptr) -> u32,
        release: unsafe extern "system" fn(Ptr) -> u32,
        get_data: unsafe extern "system" fn(Ptr, *const FormatEtc, *mut StgMedium) -> Hresult,
    }

    #[repr(C)]
    struct MockDataObj {
        vtbl: *const MockDataObjVtbl,
        refs: AtomicU32,
        hdrop_bytes: Vec<u8>,
    }

    static MOCK_VTBL: MockDataObjVtbl = MockDataObjVtbl {
        query_interface: mock_qi,
        add_ref: mock_add_ref,
        release: mock_release,
        get_data: mock_get_data,
    };

    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalAlloc(u_flags: u32, dw_bytes: usize) -> Ptr;
        fn GlobalLock(h_mem: Ptr) -> Ptr;
        fn GlobalUnlock(h_mem: Ptr) -> i32;
        fn GlobalFree(h_mem: Ptr) -> Ptr;
    }

    #[link(name = "user32")]
    extern "system" {
        fn CreatePopupMenu() -> Ptr;
        fn DestroyMenu(h_menu: Ptr) -> i32;
        fn GetMenuItemCount(h_menu: Ptr) -> i32;
        fn GetSubMenu(h_menu: Ptr, n_pos: i32) -> Ptr;
        fn GetMenuItemID(h_menu: Ptr, n_pos: i32) -> u32;
        fn GetMenuState(h_menu: Ptr, id: u32, flags: u32) -> u32;
    }

    unsafe extern "system" fn mock_qi(this: Ptr, _riid: *const Guid, ppv: *mut Ptr) -> Hresult {
        *ppv = this;
        mock_add_ref(this);
        0
    }

    unsafe extern "system" fn mock_add_ref(this: Ptr) -> u32 {
        (*(this as *const MockDataObj))
            .refs
            .fetch_add(1, Ordering::Relaxed)
            + 1
    }

    unsafe extern "system" fn mock_release(this: Ptr) -> u32 {
        let left = (*(this as *const MockDataObj))
            .refs
            .fetch_sub(1, Ordering::AcqRel)
            - 1;
        if left == 0 {
            drop(Box::from_raw(this as *mut MockDataObj));
        }
        left
    }

    unsafe extern "system" fn mock_get_data(
        this: Ptr,
        fmt: *const FormatEtc,
        medium: *mut StgMedium,
    ) -> Hresult {
        const CF_HDROP: u16 = 15;
        const TYMED_HGLOBAL: u32 = 1;
        const GMEM_MOVEABLE: u32 = 0x0002;
        if (*fmt).cf_format != CF_HDROP {
            return 0x8004_006A_u32 as i32; // DV_E_FORMATETC
        }
        let obj = &*(this as *const MockDataObj);
        let hmem = GlobalAlloc(GMEM_MOVEABLE, obj.hdrop_bytes.len());
        if hmem.is_null() {
            return 0x8007_000E_u32 as i32;
        }
        let locked = GlobalLock(hmem) as *mut u8;
        if locked.is_null() {
            GlobalFree(hmem);
            return 0x8000_4005_u32 as i32;
        }
        ptr::copy_nonoverlapping(obj.hdrop_bytes.as_ptr(), locked, obj.hdrop_bytes.len());
        GlobalUnlock(hmem);
        (*medium).tymed = TYMED_HGLOBAL;
        (*medium).union_ptr = hmem;
        (*medium).p_unk_for_release = ptr::null_mut();
        0
    }

    fn build_wide_hdrop(paths: &[String]) -> Vec<u8> {
        let mut units = Vec::new();
        for p in paths {
            units.extend(p.encode_utf16());
            units.push(0);
        }
        units.push(0);
        let mut buf = Vec::new();
        buf.extend_from_slice(&20u32.to_le_bytes());
        buf.extend_from_slice(&0i32.to_le_bytes());
        buf.extend_from_slice(&0i32.to_le_bytes());
        buf.extend_from_slice(&0i32.to_le_bytes());
        buf.extend_from_slice(&1i32.to_le_bytes());
        for u in units {
            buf.extend_from_slice(&u.to_le_bytes());
        }
        buf
    }

    #[test]
    fn com_shell_ext_builds_eager_submenu_for_large_selection_and_unloads() {
        let _guard = super::com::NATIVE_TEST_LOCK.lock().unwrap();
        let paths: Vec<String> = (0..150)
            .map(|i| format!(r"C:\Temp\item-{i:03}.txt"))
            .collect();
        let data_obj = Box::into_raw(Box::new(MockDataObj {
            vtbl: &MOCK_VTBL,
            refs: AtomicU32::new(1),
            hdrop_bytes: build_wide_hdrop(&paths),
        })) as Ptr;

        unsafe {
            let mut factory: Ptr = ptr::null_mut();
            let hr = DllGetClassObject(&CLSID_SHELL_EXT, &IID_ICLASS_FACTORY, &mut factory);
            assert_eq!(hr, 0);
            assert!(!factory.is_null());

            let cf_vtbl = *(factory as *const *const usize);
            let cf_release: unsafe extern "system" fn(Ptr) -> u32 =
                std::mem::transmute_copy::<usize, _>(&*cf_vtbl.add(2));
            let create_instance: unsafe extern "system" fn(
                Ptr,
                Ptr,
                *const Guid,
                *mut Ptr,
            ) -> Hresult = std::mem::transmute_copy::<usize, _>(&*cf_vtbl.add(3));

            let mut shell_init: Ptr = ptr::null_mut();
            let hr = create_instance(
                factory,
                ptr::null_mut(),
                &IID_ISHELL_EXT_INIT,
                &mut shell_init,
            );
            assert_eq!(hr, 0);
            assert!(!shell_init.is_null());
            cf_release(factory);

            let init_vtbl = *(shell_init as *const *const usize);
            let init_qi: unsafe extern "system" fn(Ptr, *const Guid, *mut Ptr) -> Hresult =
                std::mem::transmute_copy::<usize, _>(&*init_vtbl.add(0));
            let init_release: unsafe extern "system" fn(Ptr) -> u32 =
                std::mem::transmute_copy::<usize, _>(&*init_vtbl.add(2));
            let initialize: unsafe extern "system" fn(Ptr, Ptr, Ptr, Ptr) -> Hresult =
                std::mem::transmute_copy::<usize, _>(&*init_vtbl.add(3));

            let mut ctx_menu: Ptr = ptr::null_mut();
            assert_eq!(init_qi(shell_init, &IID_ICONTEXT_MENU, &mut ctx_menu), 0);

            // Verify COM identity rule from IContextMenu back to IUnknown.
            let cm_vtbl = *(ctx_menu as *const *const usize);
            let cm_qi: unsafe extern "system" fn(Ptr, *const Guid, *mut Ptr) -> Hresult =
                std::mem::transmute_copy::<usize, _>(&*cm_vtbl.add(0));
            let cm_release: unsafe extern "system" fn(Ptr) -> u32 =
                std::mem::transmute_copy::<usize, _>(&*cm_vtbl.add(2));
            let query_context_menu: unsafe extern "system" fn(
                Ptr,
                Ptr,
                u32,
                u32,
                u32,
                u32,
            ) -> Hresult = std::mem::transmute_copy::<usize, _>(&*cm_vtbl.add(3));
            let get_command_string: unsafe extern "system" fn(
                Ptr,
                usize,
                u32,
                *const u32,
                *mut u8,
                u32,
            ) -> Hresult = std::mem::transmute_copy::<usize, _>(&*cm_vtbl.add(5));

            let mut unk_from_init: Ptr = ptr::null_mut();
            let mut unk_from_cm: Ptr = ptr::null_mut();
            assert_eq!(init_qi(shell_init, &IID_IUNKNOWN, &mut unk_from_init), 0);
            assert_eq!(cm_qi(ctx_menu, &IID_IUNKNOWN, &mut unk_from_cm), 0);
            assert_eq!(unk_from_init, unk_from_cm);
            init_release(unk_from_init);
            init_release(unk_from_cm);

            assert_eq!(
                initialize(shell_init, ptr::null_mut(), data_obj, ptr::null_mut()),
                0
            );
            mock_release(data_obj);

            // Redirect APPDATA away from user's profile so default Submenu settings apply cleanly.
            let temp_cfg =
                std::env::temp_dir().join(format!("zap-shellext-cfg-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&temp_cfg);
            std::env::set_var("APPDATA", &temp_cfg);

            let hmenu = CreatePopupMenu();
            let qhr = query_context_menu(ctx_menu, hmenu, 0, 100, 200, 0x0004);
            assert_eq!(qhr, 4, "3 submenu items + 1 parent submenu item");
            assert_eq!(GetMenuItemCount(hmenu), 1);

            // Without WM_INITMENUPOPUP, the submenu is already populated.
            let hsub = GetSubMenu(hmenu, 0);
            assert!(!hsub.is_null());
            assert_eq!(GetMenuItemCount(hsub), 4, "3 actions + 1 separator");
            assert_eq!(GetMenuItemID(hsub, 0), 100);
            assert_eq!(GetMenuItemID(hsub, 1), 101);
            assert_eq!(GetMenuItemID(hsub, 3), 102);

            let mut verb_buf = [0u8; 64];
            assert_eq!(
                get_command_string(ctx_menu, 2, 0, ptr::null(), verb_buf.as_mut_ptr(), 64),
                0
            );
            let cstr = std::ffi::CStr::from_ptr(verb_buf.as_ptr() as *const i8)
                .to_str()
                .unwrap();
            assert_eq!(cstr, "zap_delete");

            DestroyMenu(hmenu);

            // Reuse this handler with an oversized, then a malformed drop.
            // Neither may retain the previous shortcut or invoke a process.
            let repeated =
                vec![String::from(r"C:\Fixture\one"); super::paths::selection::MAX_INPUT_PATHS + 1];
            let mut invalid = build_wide_hdrop(&paths);
            invalid[..4].copy_from_slice(&u32::MAX.to_le_bytes());
            let invalid_arg = 0x8007_0057_u32 as i32;
            for (bytes, expected, hints) in [
                (build_wide_hdrop(&repeated), 0, 1),
                (invalid, invalid_arg, 0),
            ] {
                let data = Box::into_raw(Box::new(MockDataObj {
                    vtbl: &MOCK_VTBL,
                    refs: AtomicU32::new(1),
                    hdrop_bytes: bytes,
                })) as Ptr;
                assert_eq!(
                    initialize(shell_init, ptr::null_mut(), data, ptr::null_mut()),
                    expected
                );
                mock_release(data);
                let menu = CreatePopupMenu();
                assert_eq!(
                    query_context_menu(ctx_menu, menu, 0, 100, 200, 0x0004),
                    hints
                );
                assert_eq!(GetMenuItemCount(menu), hints);
                if hints == 1 {
                    let state = GetMenuState(menu, 0, 0x400); // MF_BYPOSITION
                    assert_ne!(state, u32::MAX);
                    assert_ne!(state & 3, 0); // disabled or grayed
                }
                for id in 0..3 {
                    assert_eq!(
                        get_command_string(ctx_menu, id, 0, ptr::null(), verb_buf.as_mut_ptr(), 64),
                        invalid_arg
                    );
                }
                DestroyMenu(menu);
            }
            std::env::remove_var("APPDATA");
            let _ = std::fs::remove_dir_all(&temp_cfg);

            cm_release(ctx_menu);
            init_release(shell_init);
            assert_eq!(DllCanUnloadNow(), 0, "DLL must report S_OK once released");
        }
    }
}
