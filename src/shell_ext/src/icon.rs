//! Loads the Zap icon into a 32-bit top-down ARGB `HBITMAP` suitable for
//! Win32 context menu items (`MENUITEMINFOW::hbmpItem`).

#![cfg(windows)]

use std::ffi::c_void;
use std::path::Path;

type Ptr = *mut c_void;

const IMAGE_ICON: u32 = 1;
const LR_LOADFROMFILE: u32 = 0x0010;
const LR_DEFAULTCOLOR: u32 = 0x0000;
const SM_CXSMICON: i32 = 49;
const SM_CYSMICON: i32 = 50;
const BI_RGB: u32 = 0;
const DIB_RGB_COLORS: u32 = 0;
const DI_NORMAL: u32 = 0x0003;

#[repr(C)]
struct BitmapInfoHeader {
    bi_size: u32,
    bi_width: i32,
    bi_height: i32,
    bi_planes: u16,
    bi_bit_count: u16,
    bi_compression: u32,
    bi_size_image: u32,
    bi_x_pels_per_meter: i32,
    bi_y_pels_per_meter: i32,
    bi_clr_used: u32,
    bi_clr_important: u32,
}

#[repr(C)]
struct BitmapInfo {
    bmi_header: BitmapInfoHeader,
    bmi_colors: [u32; 1],
}

#[link(name = "user32")]
extern "system" {
    fn GetSystemMetrics(n_index: i32) -> i32;
    fn LoadImageW(h_inst: Ptr, name: *const u16, type_: u32, cx: i32, cy: i32, fu_load: u32)
        -> Ptr;
    fn DrawIconEx(
        hdc: Ptr,
        x_left: i32,
        y_top: i32,
        h_icon: Ptr,
        cx_width: i32,
        cy_width: i32,
        i_step_if_ani_cur: u32,
        hbr_flicker_free_draw: Ptr,
        di_flags: u32,
    ) -> i32;
    fn DestroyIcon(h_icon: Ptr) -> i32;
}

#[link(name = "shell32")]
extern "system" {
    fn ExtractIconExW(
        lpsz_file: *const u16,
        n_icon_index: i32,
        phicon_large: *mut Ptr,
        phicon_small: *mut Ptr,
        n_icons: u32,
    ) -> u32;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateCompatibleDC(hdc: Ptr) -> Ptr;
    fn DeleteDC(hdc: Ptr) -> i32;
    fn CreateDIBSection(
        hdc: Ptr,
        pbmi: *const BitmapInfo,
        usage: u32,
        ppv_bits: *mut Ptr,
        h_section: Ptr,
        offset: u32,
    ) -> Ptr;
    fn SelectObject(hdc: Ptr, h: Ptr) -> Ptr;
    pub fn DeleteObject(ho: Ptr) -> i32;
}

fn wide(text: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    text.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Render `zap.ico` (falling back to `zapg.exe` resource icon) into an owned
/// 32-bit ARGB `HBITMAP`, or null if no icon can be loaded.
pub fn load_menu_bitmap(dll_dir: &Path) -> Ptr {
    // SAFETY: GetSystemMetrics accepts SM_CXSMICON/SM_CYSMICON with no preconditions.
    let cx = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16);
    let cy = unsafe { GetSystemMetrics(SM_CYSMICON) }.max(16);

    let ico_path = wide(&dll_dir.join("zap.ico"));
    // SAFETY: `ico_path` is NUL-terminated UTF-16.
    let mut hicon = unsafe {
        LoadImageW(
            std::ptr::null_mut(),
            ico_path.as_ptr(),
            IMAGE_ICON,
            cx,
            cy,
            LR_LOADFROMFILE | LR_DEFAULTCOLOR,
        )
    };
    if hicon.is_null() {
        let exe_path = wide(&dll_dir.join("zapg.exe"));
        let mut small: Ptr = std::ptr::null_mut();
        // SAFETY: `exe_path` is NUL-terminated UTF-16 and `small` is a valid out-pointer.
        let extracted =
            unsafe { ExtractIconExW(exe_path.as_ptr(), 0, std::ptr::null_mut(), &mut small, 1) };
        if extracted > 0 && !small.is_null() {
            hicon = small;
        }
    }
    if hicon.is_null() {
        return std::ptr::null_mut();
    }

    let bmi = BitmapInfo {
        bmi_header: BitmapInfoHeader {
            bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
            bi_width: cx,
            bi_height: -cy,
            bi_planes: 1,
            bi_bit_count: 32,
            bi_compression: BI_RGB,
            bi_size_image: 0,
            bi_x_pels_per_meter: 0,
            bi_y_pels_per_meter: 0,
            bi_clr_used: 0,
            bi_clr_important: 0,
        },
        bmi_colors: [0],
    };

    // SAFETY: Screen DC, DIBSection, DrawIconEx, and GDI cleanup are balanced.
    unsafe {
        let mem_dc = CreateCompatibleDC(std::ptr::null_mut());
        if mem_dc.is_null() {
            DestroyIcon(hicon);
            return std::ptr::null_mut();
        }
        let mut bits: Ptr = std::ptr::null_mut();
        let hbmp = CreateDIBSection(
            mem_dc,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        if hbmp.is_null() || bits.is_null() {
            if !hbmp.is_null() {
                DeleteObject(hbmp);
            }
            DeleteDC(mem_dc);
            DestroyIcon(hicon);
            return std::ptr::null_mut();
        }

        let pixel_count = (cx as usize).saturating_mul(cy as usize);
        let pixels = std::slice::from_raw_parts_mut(bits as *mut u32, pixel_count);
        pixels.fill(0);

        let old = SelectObject(mem_dc, hbmp);
        let ok = DrawIconEx(
            mem_dc,
            0,
            0,
            hicon,
            cx,
            cy,
            0,
            std::ptr::null_mut(),
            DI_NORMAL,
        );
        SelectObject(mem_dc, old);
        DeleteDC(mem_dc);
        DestroyIcon(hicon);

        if ok == 0 {
            DeleteObject(hbmp);
            return std::ptr::null_mut();
        }

        // Legacy non-alpha icons leave alpha=0 everywhere; promote non-black pixels.
        if pixels.iter().all(|&p| (p >> 24) == 0) {
            for p in pixels.iter_mut() {
                if *p != 0 {
                    *p |= 0xFF00_0000;
                }
            }
        }
        hbmp
    }
}
