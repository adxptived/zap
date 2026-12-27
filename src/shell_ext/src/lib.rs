#[cfg(windows)]
pub mod com;
#[cfg(test)]
mod controls_tests;
pub mod explorer_command;
#[cfg(windows)]
mod icon;
pub mod paths;
#[cfg(any(windows, test))]
mod query;
pub mod settings;

/// Route COM class-factory lookup across both Zap shell handlers:
/// - [`explorer_command::CLSID_EXPLORER_COMMAND`] (Windows 11 top-level `IExplorerCommand`)
/// - [`com::CLSID_SHELL_EXT`] (classic `IContextMenu` / `IShellExtInit`)
///
/// # Safety
/// `rclsid`, `riid`, and `ppv` must point to valid memory owned by the caller.
#[cfg(windows)]
pub unsafe fn dispatch_class_object(
    rclsid: *const com::Guid,
    riid: *const com::Guid,
    ppv: *mut *mut std::ffi::c_void,
) -> i32 {
    const E_POINTER: i32 = 0x8000_4003_u32 as i32;
    const E_INVALIDARG: i32 = 0x8007_0057_u32 as i32;

    if ppv.is_null() {
        return E_POINTER;
    }
    *ppv = std::ptr::null_mut();
    if rclsid.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    let clsid = *rclsid;
    let cmd_guid = explorer_command::CommandGuid(clsid.0, clsid.1, clsid.2, clsid.3);
    if cmd_guid == explorer_command::CLSID_EXPLORER_COMMAND {
        explorer_command::get_class_object(rclsid, riid, ppv)
    } else {
        com::DllGetClassObject(rclsid, riid, ppv)
    }
}

/// Return `true` when both the classic `IContextMenu` and Windows 11
/// `IExplorerCommand` COM servers have zero active objects and locks.
#[cfg(windows)]
pub fn can_unload_now() -> bool {
    // SAFETY: `DllCanUnloadNow` has no pointer preconditions.
    let classic_idle = unsafe { com::DllCanUnloadNow() } == 0;
    classic_idle && explorer_command::can_unload_now()
}

#[cfg(test)]
mod explorer_command_contract_tests {
    use super::explorer_command::{
        icon_spec, subcommands_for, CommandKind, SelectionState, CLSID_EXPLORER_COMMAND,
        CLSID_EXPLORER_COMMAND_STR, ECF_DEFAULT, ECF_HASSUBCOMMANDS, ECF_ISSEPARATOR, ECS_DISABLED,
        ECS_ENABLED, ECS_HIDDEN,
    };
    use super::settings::{Language, MenuAction, MenuLayout, ShellMenuConfig};
    use std::path::Path;

    #[test]
    fn explorer_command_titles_flags_and_states_follow_settings() {
        let mut cfg = ShellMenuConfig {
            language: Language::English,
            ..ShellMenuConfig::default()
        };

        assert_eq!(CommandKind::Root.title(&cfg), Some("Zap"));
        assert_eq!(
            CommandKind::Action(MenuAction::Dialog).title(&cfg),
            Some("Delete with confirmation…")
        );
        assert_eq!(
            CommandKind::Action(MenuAction::Recycle).title(&cfg),
            Some("Move to Recycle Bin")
        );
        assert_eq!(
            CommandKind::Action(MenuAction::QuickDelete).title(&cfg),
            Some("Delete permanently (no confirmation)")
        );
        assert_eq!(CommandKind::Separator.title(&cfg), None);

        cfg.language = Language::Russian;
        assert_eq!(CommandKind::Root.title(&cfg), Some("Zap"));
        assert_eq!(
            CommandKind::Action(MenuAction::Dialog).title(&cfg),
            Some("Удалить с подтверждением…")
        );

        assert_eq!(CommandKind::Root.flags(), ECF_HASSUBCOMMANDS);
        assert_eq!(CommandKind::Action(MenuAction::Dialog).flags(), ECF_DEFAULT);
        assert_eq!(CommandKind::Separator.flags(), ECF_ISSEPARATOR);

        // Enabled / Shift-only / Selection states
        assert_eq!(
            CommandKind::Root.state(&cfg, SelectionState::Valid, false),
            ECS_ENABLED
        );
        assert_eq!(
            CommandKind::Root.state(&cfg, SelectionState::Empty, false),
            ECS_HIDDEN
        );
        assert_eq!(
            CommandKind::Root.state(&cfg, SelectionState::TooLarge, false),
            ECS_DISABLED
        );
        assert_eq!(
            CommandKind::Separator.state(&cfg, SelectionState::TooLarge, false),
            ECS_HIDDEN
        );

        cfg.shift_only = true;
        assert_eq!(
            CommandKind::Root.state(&cfg, SelectionState::Valid, false),
            ECS_HIDDEN
        );
        assert_eq!(
            CommandKind::Root.state(&cfg, SelectionState::Valid, true),
            ECS_ENABLED
        );

        cfg.enabled = false;
        assert_eq!(
            CommandKind::Root.state(&cfg, SelectionState::Valid, true),
            ECS_HIDDEN
        );
    }

    #[test]
    fn explorer_command_subcommands_icons_and_clsid_contract() {
        let cfg = ShellMenuConfig {
            layout: MenuLayout::Flat,
            ..ShellMenuConfig::default()
        };
        // Win11 top-level root always emits submenu structure with separator before QuickDelete.
        assert_eq!(
            subcommands_for(&cfg),
            vec![
                CommandKind::Action(MenuAction::Dialog),
                CommandKind::Action(MenuAction::Recycle),
                CommandKind::Separator,
                CommandKind::Action(MenuAction::QuickDelete),
            ]
        );

        let no_icons = ShellMenuConfig {
            icons: false,
            ..ShellMenuConfig::default()
        };
        assert_eq!(icon_spec(&no_icons, Path::new("nonexistent")), None);
        assert!(icon_spec(&cfg, Path::new("nonexistent"))
            .unwrap()
            .ends_with("zapg.exe,0"));

        // CLSID string matches numeric GUID and all canonical GUIDs are distinct.
        assert_eq!(
            CLSID_EXPLORER_COMMAND_STR,
            "{9B4C2E1A-7F3D-4A8B-B62E-5C1D8E4A9F31}"
        );
        assert_eq!(CommandKind::Root.canonical_guid(), CLSID_EXPLORER_COMMAND);
        let guids = [
            CommandKind::Root.canonical_guid(),
            CommandKind::Action(MenuAction::Dialog).canonical_guid(),
            CommandKind::Action(MenuAction::Recycle).canonical_guid(),
            CommandKind::Action(MenuAction::QuickDelete).canonical_guid(),
            CommandKind::Separator.canonical_guid(),
        ];
        for i in 0..guids.len() {
            for j in (i + 1)..guids.len() {
                assert_ne!(guids[i], guids[j]);
            }
        }
    }
}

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

    #[test]
    fn explorer_command_com_dispatch_and_subcommand_enumeration() {
        use super::dispatch_class_object;
        use super::explorer_command::{
            can_unload_now as ec_can_unload, CommandGuid, CLSID_EXPLORER_COMMAND,
            ECF_HASSUBCOMMANDS, ECS_HIDDEN, IID_IENUM_EXPLORER_COMMAND, IID_IEXPLORER_COMMAND,
        };

        #[link(name = "ole32")]
        extern "system" {
            fn CoTaskMemFree(pv: Ptr);
        }

        let _guard = super::com::NATIVE_TEST_LOCK.lock().unwrap();
        let clsid_ec = Guid(
            CLSID_EXPLORER_COMMAND.0,
            CLSID_EXPLORER_COMMAND.1,
            CLSID_EXPLORER_COMMAND.2,
            CLSID_EXPLORER_COMMAND.3,
        );
        let unknown_clsid = Guid(0x1111_2222, 0x3333, 0x4444, [0; 8]);
        const CLASS_E_CLASSNOTAVAILABLE: Hresult = 0x8004_0111_u32 as i32;

        unsafe {
            let mut factory: Ptr = ptr::null_mut();
            assert_eq!(
                dispatch_class_object(&unknown_clsid, &IID_ICLASS_FACTORY, &mut factory),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(factory.is_null());

            // Dispatch CLSID_EXPLORER_COMMAND -> IClassFactory -> IExplorerCommand.
            assert_eq!(
                dispatch_class_object(&clsid_ec, &IID_ICLASS_FACTORY, &mut factory),
                0
            );
            assert!(!factory.is_null());

            let cf_vtbl = *(factory as *const *const usize);
            let cf_release: unsafe extern "system" fn(Ptr) -> u32 =
                std::mem::transmute_copy::<usize, _>(&*cf_vtbl.add(2));
            let create_instance: unsafe extern "system" fn(
                Ptr,
                Ptr,
                *const CommandGuid,
                *mut Ptr,
            ) -> Hresult = std::mem::transmute_copy::<usize, _>(&*cf_vtbl.add(3));

            let mut root_cmd: Ptr = ptr::null_mut();
            assert_eq!(
                create_instance(
                    factory,
                    ptr::null_mut(),
                    &IID_IEXPLORER_COMMAND,
                    &mut root_cmd,
                ),
                0
            );
            assert!(!root_cmd.is_null());
            cf_release(factory);

            let ec_vtbl = *(root_cmd as *const *const usize);
            let ec_release: unsafe extern "system" fn(Ptr) -> u32 =
                std::mem::transmute_copy::<usize, _>(&*ec_vtbl.add(2));
            let ec_get_title: unsafe extern "system" fn(Ptr, Ptr, *mut *mut u16) -> Hresult =
                std::mem::transmute_copy::<usize, _>(&*ec_vtbl.add(3));
            let ec_get_canonical: unsafe extern "system" fn(Ptr, *mut CommandGuid) -> Hresult =
                std::mem::transmute_copy::<usize, _>(&*ec_vtbl.add(6));
            let ec_get_state: unsafe extern "system" fn(Ptr, Ptr, i32, *mut u32) -> Hresult =
                std::mem::transmute_copy::<usize, _>(&*ec_vtbl.add(7));
            let ec_get_flags: unsafe extern "system" fn(Ptr, *mut u32) -> Hresult =
                std::mem::transmute_copy::<usize, _>(&*ec_vtbl.add(9));
            let ec_enum_sub: unsafe extern "system" fn(Ptr, *mut Ptr) -> Hresult =
                std::mem::transmute_copy::<usize, _>(&*ec_vtbl.add(10));

            let mut title_ptr: *mut u16 = ptr::null_mut();
            assert_eq!(ec_get_title(root_cmd, ptr::null_mut(), &mut title_ptr), 0);
            assert!(!title_ptr.is_null());
            let mut len = 0usize;
            while *title_ptr.add(len) != 0 {
                len += 1;
            }
            let title = String::from_utf16(std::slice::from_raw_parts(title_ptr, len)).unwrap();
            CoTaskMemFree(title_ptr as Ptr);
            assert_eq!(title, "Zap");

            let mut canonical = CommandGuid(0, 0, 0, [0; 8]);
            assert_eq!(ec_get_canonical(root_cmd, &mut canonical), 0);
            assert_eq!(canonical, CLSID_EXPLORER_COMMAND);

            let mut flags = 0u32;
            assert_eq!(ec_get_flags(root_cmd, &mut flags), 0);
            assert_eq!(flags, ECF_HASSUBCOMMANDS);

            let mut state = 0u32;
            assert_eq!(ec_get_state(root_cmd, ptr::null_mut(), 0, &mut state), 0);
            assert_eq!(state, ECS_HIDDEN);

            // Enumerate subcommands via IEnumExplorerCommand.
            let temp_cfg = std::env::temp_dir().join(format!("zap-ec-cfg-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&temp_cfg);
            std::env::set_var("APPDATA", &temp_cfg);

            let mut enum_ptr: Ptr = ptr::null_mut();
            assert_eq!(ec_enum_sub(root_cmd, &mut enum_ptr), 0);
            assert!(!enum_ptr.is_null());

            let enum_vtbl = *(enum_ptr as *const *const usize);
            let enum_qi: unsafe extern "system" fn(Ptr, *const CommandGuid, *mut Ptr) -> Hresult =
                std::mem::transmute_copy::<usize, _>(&*enum_vtbl.add(0));
            let enum_release: unsafe extern "system" fn(Ptr) -> u32 =
                std::mem::transmute_copy::<usize, _>(&*enum_vtbl.add(2));
            let enum_next: unsafe extern "system" fn(Ptr, u32, *mut Ptr, *mut u32) -> Hresult =
                std::mem::transmute_copy::<usize, _>(&*enum_vtbl.add(3));
            let enum_reset: unsafe extern "system" fn(Ptr) -> Hresult =
                std::mem::transmute_copy::<usize, _>(&*enum_vtbl.add(5));

            let mut enum_alias: Ptr = ptr::null_mut();
            assert_eq!(
                enum_qi(enum_ptr, &IID_IENUM_EXPLORER_COMMAND, &mut enum_alias),
                0
            );
            enum_release(enum_alias);

            let mut batch: [Ptr; 8] = [ptr::null_mut(); 8];
            let mut fetched = 0u32;
            let hr = enum_next(enum_ptr, 8, batch.as_mut_ptr(), &mut fetched);
            assert_eq!(hr, 1, "S_FALSE when fewer than requested remain");
            assert_eq!(fetched, 4, "Dialog, Recycle, Separator, QuickDelete");
            for &cmd in &batch[..fetched as usize] {
                assert!(!cmd.is_null());
                ec_release(cmd);
            }

            assert_eq!(enum_reset(enum_ptr), 0);
            enum_release(enum_ptr);
            ec_release(root_cmd);

            std::env::remove_var("APPDATA");
            let _ = std::fs::remove_dir_all(&temp_cfg);

            assert!(ec_can_unload(), "all explorer command objects must release");
            assert!(super::can_unload_now());
        }
    }
}
