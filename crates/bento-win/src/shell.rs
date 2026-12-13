//! Shell helpers running in this process: icons, shortcut targets, context
//! menus and the folder picker.
//!
//! Showing a shell context menu loads the registered shell extensions into
//! Bento Desk's own process. That is the documented behavior of
//! `IContextMenu` and affects no other process.

use std::ffi::c_void;

use bento_core::geometry::Point;
use bento_core::image::Image;
use windows::Win32::Foundation::{HWND, SIZE};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDIBits, GetObjectW, HBITMAP, HGDIOBJ,
};
use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IPersistFile, STGM_READ,
};
use windows::Win32::UI::Controls::{IImageList, ILD_TRANSPARENT};
use windows::Win32::UI::Shell::{
    BHID_SFUIObject, CMF_NORMAL, CMINVOKECOMMANDINFO, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS,
    FileOpenDialog, GIL_CHECKSHIELD, GIL_SHIELD, IContextMenu, IExtractIconW, IFileOpenDialog,
    IShellItem, IShellItemImageFactory, IShellLinkW, SHCreateItemFromParsingName,
    SHDefExtractIconW, SHFILEINFOW, SHGFI_ICON, SHGFI_OVERLAYINDEX, SHGFI_SYSICONINDEX,
    SHGSI_ICONLOCATION, SHGetFileInfoW, SHGetImageList, SHGetStockIconInfo, SHIL_EXTRALARGE,
    SHIL_JUMBO, SHIL_LARGE, SHIL_SMALL, SHSTOCKICONINFO, SIGDN_FILESYSPATH, SIID_SHIELD, SIIGBF,
    SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY, SIIGBF_THUMBNAILONLY, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyIcon, DestroyMenu, GetIconInfo, HICON, ICONINFO, SW_SHOWNORMAL,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx,
};
use windows::core::{Interface, PCSTR, PCWSTR};

use crate::util::{pcwstr, wide};
use crate::window::Hwnd;

fn shell_item(path: &str) -> Option<IShellItem> {
    let w = wide(path);
    // SAFETY: NUL-terminated path, no bind context.
    // https://learn.microsoft.com/windows/win32/api/shobjidl_core/nf-shobjidl_core-shcreateitemfromparsingname
    unsafe { SHCreateItemFromParsingName(pcwstr(&w), None) }.ok()
}

/// Pixels of a bitmap as 32-bit top-down BGRA, as stored (no alpha
/// conversion).
fn bitmap_bgra(hbm: HBITMAP) -> Option<Image> {
    let mut bm = BITMAP::default();
    // SAFETY: `bm` has the size given.
    let ok = unsafe {
        GetObjectW(
            HGDIOBJ(hbm.0),
            size_of::<BITMAP>() as i32,
            Some(&mut bm as *mut BITMAP as *mut c_void),
        )
    };
    if ok == 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0 {
        return None;
    }
    let (w, h) = (bm.bmWidth, bm.bmHeight);
    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut px = vec![0u8; (w as usize) * (h as usize) * 4];
    // SAFETY: temporary DC; `px` holds w*h*4 bytes for a 32-bit top-down
    // request.
    let lines = unsafe {
        let dc = CreateCompatibleDC(None);
        let n = GetDIBits(
            dc,
            hbm,
            0,
            h as u32,
            Some(px.as_mut_ptr() as *mut c_void),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        let _ = DeleteDC(dc);
        n
    };
    (lines != 0).then_some(Image {
        width: w as u32,
        height: h as u32,
        pixels: px,
    })
}

/// Image of a shell item from `IShellItemImageFactory`, premultiplied.
fn item_image(path: &str, size: i32, flags: SIIGBF) -> Option<Image> {
    let item = shell_item(path)?;
    let factory: IShellItemImageFactory = item.cast().ok()?;
    // SAFETY: plain values; the returned HBITMAP is ours to delete.
    // https://learn.microsoft.com/windows/win32/api/shobjidl_core/nf-shobjidl_core-ishellitemimagefactory-getimage
    let hbm = unsafe { factory.GetImage(SIZE { cx: size, cy: size }, flags) }.ok()?;
    let result = bitmap_bgra(hbm).map(|mut img| {
        // The factory usually returns premultiplied pixels; if any color
        // exceeds its alpha the data is straight alpha.
        let straight = img
            .pixels
            .chunks_exact(4)
            .any(|p| p[0] > p[3] || p[1] > p[3] || p[2] > p[3]);
        if straight {
            img.premultiply();
        }
        img
    });
    // SAFETY: bitmap returned by GetImage, owned by us.
    let _ = unsafe { DeleteObject(HGDIOBJ(hbm.0)) };
    result
}

/// Icon of a file, folder or virtual item, `size` pixels square.
pub fn item_icon(path: &str, size: i32) -> Option<Image> {
    item_image(path, size, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK)
}

/// Image of an icon handle, premultiplied. Icons without alpha channel
/// take their transparency from the mask.
fn hicon_image(hicon: HICON) -> Option<Image> {
    let mut ii = ICONINFO::default();
    // SAFETY: valid icon; the bitmaps of `ii` are ours to delete.
    // https://learn.microsoft.com/windows/win32/api/winuser/nf-winuser-geticoninfo
    unsafe { GetIconInfo(hicon, &mut ii) }.ok()?;
    let color = (!ii.hbmColor.is_invalid())
        .then(|| bitmap_bgra(ii.hbmColor))
        .flatten();
    let mask = (!ii.hbmMask.is_invalid())
        .then(|| bitmap_bgra(ii.hbmMask))
        .flatten();
    // SAFETY: bitmaps created by GetIconInfo, owned by us.
    unsafe {
        if !ii.hbmColor.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(ii.hbmColor.0));
        }
        if !ii.hbmMask.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(ii.hbmMask.0));
        }
    }
    let mut img = color?;
    if img.pixels.chunks_exact(4).all(|p| p[3] == 0) {
        let mask = mask.filter(|m| m.width == img.width && m.height >= img.height)?;
        for (p, m) in img
            .pixels
            .chunks_exact_mut(4)
            .zip(mask.pixels.chunks_exact(4))
        {
            p[3] = if m[0] == 0 { 255 } else { 0 };
        }
    }
    img.premultiply();
    Some(img)
}

/// System image list showing icons of about `size` pixels.
fn image_list_for(size: i32) -> u32 {
    match size {
        ..=16 => SHIL_SMALL,
        17..=32 => SHIL_LARGE,
        33..=48 => SHIL_EXTRALARGE,
        _ => SHIL_JUMBO,
    }
}

/// Index of an item in the system image list (low 24 bits) and overlay
/// Explorer draws over it (shortcut arrow...): 1-based index, 0 for none.
fn system_icon(path: &str) -> Option<(i32, i32)> {
    if path.starts_with("::") {
        return None;
    }
    let w = wide(path);
    let mut info = SHFILEINFOW::default();
    // SAFETY: NUL-terminated path, `info` has the size given. SHGFI_ICON
    // (required by SHGFI_OVERLAYINDEX) returns an icon we destroy.
    // https://learn.microsoft.com/windows/win32/api/shellapi/nf-shellapi-shgetfileinfow
    let r = unsafe {
        SHGetFileInfoW(
            pcwstr(&w),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut info),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_SYSICONINDEX | SHGFI_OVERLAYINDEX,
        )
    };
    if !info.hIcon.is_invalid() {
        // SAFETY: icon returned by SHGetFileInfoW, owned by us.
        let _ = unsafe { DestroyIcon(info.hIcon) };
    }
    (r != 0).then_some((info.iIcon & 0x00FF_FFFF, (info.iIcon >> 24) & 0xFF))
}

/// Image `index` of the system image list for icons of `size` pixels. It
/// carries what the shell adds to the icon itself, such as the shield of
/// a program that runs as administrator.
fn system_list_image(index: i32, size: i32) -> Option<Image> {
    // SAFETY: COM is initialized on this thread by the caller; the icon
    // returned by GetIcon is ours to destroy.
    // https://learn.microsoft.com/windows/win32/api/shellapi/nf-shellapi-shgetimagelist
    unsafe {
        let list: IImageList = SHGetImageList(image_list_for(size) as i32).ok()?;
        let hicon = list.GetIcon(index, ILD_TRANSPARENT.0).ok()?;
        let img = hicon_image(hicon);
        let _ = DestroyIcon(hicon);
        img
    }
}

/// Image of an overlay of the system image list for icons of `size` pixels.
fn overlay_image(overlay: i32, size: i32) -> Option<Image> {
    // SAFETY: COM is initialized on this thread by the caller; the icon
    // returned by GetIcon is ours to destroy.
    // https://learn.microsoft.com/windows/win32/api/shellapi/nf-shellapi-shgetimagelist
    unsafe {
        let list: IImageList = SHGetImageList(image_list_for(size) as i32).ok()?;
        let index = list.GetOverlayImage(overlay).ok()?;
        let hicon = list.GetIcon(index, ILD_TRANSPARENT.0).ok()?;
        let img = hicon_image(hicon);
        let _ = DestroyIcon(hicon);
        img
    }
}

/// Images of a desktop item as Explorer shows it, premultiplied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopItemImage {
    /// Thumbnail or icon of the system image list, fitted in the icon size.
    pub image: Image,
    /// Overlay over the bottom-left corner (shortcut arrow...), two thirds
    /// of the icon size.
    pub overlay: Option<Image>,
    /// Shield of a program that runs as administrator, over the
    /// bottom-right corner, half the icon size.
    pub shield: Option<Image>,
    /// Label drawn like Explorer draws it (see [`icon_label_image`]),
    /// centered under the image.
    pub label: Option<Image>,
}

/// Images of a desktop item for icons of `size` pixels, its label `name`
/// laid out in `label_width` pixels. Icon handlers may need a
/// single-threaded apartment: call from an STA thread.
pub fn desktop_item_image(
    path: &str,
    name: &str,
    size: i32,
    label_width: i32,
) -> Option<DesktopItemImage> {
    let sys = system_icon(path);
    // Internet shortcuts get a generic thumbnail: Explorer shows their
    // icon. A shortcut to a folder shows the folder's preview, like the
    // folder itself.
    let url = path.to_ascii_lowercase().ends_with(".url");
    let thumbnail = (!url)
        .then(|| item_image(path, size, SIIGBF_THUMBNAILONLY))
        .flatten();
    // The system list only at the size of the icon: Explorer scales the
    // others its own way, as the image factory does.
    let image = thumbnail
        .or_else(|| {
            sys.and_then(|(index, _)| system_list_image(index, size))
                .filter(|i| i.width == size as u32 && i.height == size as u32)
        })
        .or_else(|| item_image(path, size, SIIGBF_ICONONLY))?;
    let overlay = match sys {
        Some((_, ov)) if ov > 0 => overlay_image(ov, overlay_size(size)),
        _ => None,
    };
    let shield = has_shield(path)
        .then(|| shield_image(shield_source_size(size)))
        .flatten();
    Some(DesktopItemImage {
        image,
        overlay,
        shield,
        label: icon_label_image(name, label_width),
    })
}

/// Label of a desktop icon drawn like Explorer draws it: GDI text in the
/// icon title font at the system DPI, white, centered, two lines at most
/// with an ellipsis, ClearType when the system uses it, over a soft dark
/// shadow. Premultiplied, `width` pixels wide.
///
/// ClearType gives each color channel its own coverage, which a single
/// alpha channel cannot hold: the text is drawn white on black and each
/// pixel keeps its colors with the largest coverage as alpha. That is
/// exact over a dark background and close over a light one.
pub fn icon_label_image(text: &str, width: i32) -> Option<Image> {
    use windows::Win32::Foundation::{COLORREF, RECT};
    use windows::Win32::Graphics::Gdi::{
        CreateDIBSection, CreateFontIndirectW, DT_CALCRECT, DT_CENTER, DT_EDITCONTROL,
        DT_END_ELLIPSIS, DT_NOPREFIX, DT_WORDBREAK, DrawTextW, GdiFlush, GetTextMetricsW, LOGFONTW,
        SelectObject, SetBkMode, SetTextColor, TEXTMETRICW, TRANSPARENT,
    };
    use windows::Win32::UI::HiDpi::{GetDpiForSystem, SystemParametersInfoForDpi};
    use windows::Win32::UI::WindowsAndMessaging::SPI_GETICONTITLELOGFONT;

    if text.is_empty() || width <= 0 {
        return None;
    }
    let mut lf = LOGFONTW::default();
    // SAFETY: `lf` is a LOGFONTW of the size given; plain DPI query.
    unsafe {
        SystemParametersInfoForDpi(
            SPI_GETICONTITLELOGFONT.0,
            size_of::<LOGFONTW>() as u32,
            Some(&mut lf as *mut LOGFONTW as *mut c_void),
            0,
            GetDpiForSystem(),
        )
    }
    .ok()?;
    // SAFETY: GDI objects created here are selected out and deleted before
    // returning; the DIB bits stay valid while the bitmap lives and are
    // read after GdiFlush.
    unsafe {
        let font = CreateFontIndirectW(&lf);
        if font.is_invalid() {
            return None;
        }
        let dc = CreateCompatibleDC(None);
        let old_font = SelectObject(dc, HGDIOBJ(font.0));
        let mut tm = TEXTMETRICW::default();
        let _ = GetTextMetricsW(dc, &mut tm);
        let line = tm.tmHeight.max(1);
        // Two lines and the shadow below.
        let height = 2 * line + 2;
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let result = match CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bmp) if !bits.is_null() => {
                let old_bmp = SelectObject(dc, HGDIOBJ(bmp.0));
                SetBkMode(dc, TRANSPARENT);
                SetTextColor(dc, COLORREF(0x00FF_FFFF));
                let n = (width as usize) * (height as usize) * 4;
                let flags =
                    DT_CENTER | DT_WORDBREAK | DT_EDITCONTROL | DT_END_ELLIPSIS | DT_NOPREFIX;
                // Like Explorer, the lines are centered in a box as wide as
                // the longest one, itself centered: the rounding of short
                // lines then matches.
                let mut calc = RECT {
                    left: 0,
                    top: 0,
                    right: width,
                    bottom: 2 * line,
                };
                let mut w: Vec<u16> = text.encode_utf16().collect();
                DrawTextW(dc, &mut w, &mut calc, flags | DT_CALCRECT);
                let used = calc.right.clamp(1, width);
                let left = (width - used) / 2;
                let draw = |dx: i32, dy: i32| -> Vec<u8> {
                    std::ptr::write_bytes(bits as *mut u8, 0, n);
                    let mut w: Vec<u16> = text.encode_utf16().collect();
                    let mut r = RECT {
                        left: left + dx,
                        top: dy,
                        right: left + used + dx,
                        bottom: 2 * line + dy,
                    };
                    DrawTextW(dc, &mut w, &mut r, flags);
                    let _ = GdiFlush();
                    std::slice::from_raw_parts(bits as *const u8, n).to_vec()
                };
                let shadow = draw(1, 1);
                let glyphs = draw(0, 0);
                SelectObject(dc, old_bmp);
                let _ = DeleteObject(HGDIOBJ(bmp.0));
                let mut px = vec![0u8; n];
                for ((o, g), s) in px
                    .chunks_exact_mut(4)
                    .zip(glyphs.chunks_exact(4))
                    .zip(shadow.chunks_exact(4))
                {
                    let a_text = g[0].max(g[1]).max(g[2]) as u32;
                    let a_shadow = s[0].max(s[1]).max(s[2]) as u32 * 3 / 4;
                    // Text over its black shadow, premultiplied.
                    let a = a_text + (255 - a_text) * a_shadow / 255;
                    o[0] = g[0];
                    o[1] = g[1];
                    o[2] = g[2];
                    o[3] = a as u8;
                }
                Some(Image {
                    width: width as u32,
                    height: height as u32,
                    pixels: px,
                })
            }
            _ => None,
        };
        SelectObject(dc, old_font);
        let _ = DeleteObject(HGDIOBJ(font.0));
        let _ = DeleteDC(dc);
        result
    }
}

/// True when Explorer draws the administrator shield over the item.
/// <https://learn.microsoft.com/windows/win32/api/shlobj_core/nf-shlobj_core-iextracticonw-geticonlocation>
fn has_shield(path: &str) -> bool {
    let Some(item) = shell_item(path) else {
        return false;
    };
    // SAFETY: BHID_SFUIObject asks the item for its IExtractIconW.
    let Ok(ex) = (unsafe { item.BindToHandler::<_, IExtractIconW>(None, &BHID_SFUIObject) }) else {
        return false;
    };
    let mut file = [0u16; 260];
    let (mut index, mut flags) = (0i32, 0u32);
    // SAFETY: the buffer length is passed by the binding; out pointers to
    // locals.
    let ok = unsafe { ex.GetIconLocation(GIL_CHECKSHIELD, &mut file, &mut index, &mut flags) };
    ok.is_ok() && flags & GIL_SHIELD != 0
}

/// Stock shield icon, `size` pixels.
fn shield_image(size: i32) -> Option<Image> {
    let mut info = SHSTOCKICONINFO {
        cbSize: size_of::<SHSTOCKICONINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `info` has its size set; SHGSI_ICONLOCATION only fills the
    // path and index.
    // https://learn.microsoft.com/windows/win32/api/shellapi/nf-shellapi-shgetstockiconinfo
    unsafe { SHGetStockIconInfo(SIID_SHIELD, SHGSI_ICONLOCATION, &mut info) }.ok()?;
    let mut hicon = HICON::default();
    // SAFETY: NUL-terminated path from the shell; the icon is ours to
    // destroy.
    // https://learn.microsoft.com/windows/win32/api/shlobj_core/nf-shlobj_core-shdefextracticonw
    unsafe {
        SHDefExtractIconW(
            PCWSTR(info.szPath.as_ptr()),
            info.iIcon,
            0,
            Some(&mut hicon),
            None,
            size.max(1) as u32,
        )
    }
    .ok()
    .ok()?;
    let img = hicon_image(hicon);
    // SAFETY: icon created by SHDefExtractIconW.
    let _ = unsafe { DestroyIcon(hicon) };
    img
}

/// Size of the overlays (shortcut arrow...) Explorer draws, unscaled, over
/// a desktop icon of `size` pixels: those of the image list one step below
/// the icon's, the small one at least (measured: 32 over icons of 32 and
/// 48 pixels, 48 over icons of 96).
fn overlay_size(size: i32) -> i32 {
    match size {
        ..=16 => 16,
        17..=48 => 32,
        _ => 48,
    }
}

/// Size at which Explorer reads the shield it draws over half of a
/// desktop icon of `size` pixels, scaled down to that half (measured: 16
/// for icons of 32 pixels, 32 for 48, 256 for 96).
fn shield_source_size(size: i32) -> i32 {
    match size {
        ..=32 => 16,
        33..=48 => 32,
        _ => 256,
    }
}

/// Target path of a `.lnk` shortcut.
pub fn shortcut_target(path: &str) -> Option<String> {
    // SAFETY: in-process ShellLink object; COM initialized by the caller.
    let link: IShellLinkW =
        unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }.ok()?;
    let file: IPersistFile = link.cast().ok()?;
    let w = wide(path);
    // SAFETY: NUL-terminated path, read-only mode.
    unsafe { file.Load(pcwstr(&w), STGM_READ) }.ok()?;
    let mut buf = vec![0u16; 1024];
    // SAFETY: buffer valid for its length; NULL find data.
    // SLGP_RAWPATH = 4 keeps environment variables unexpanded.
    unsafe { link.GetPath(&mut buf, std::ptr::null_mut(), 4) }.ok()?;
    let s = crate::util::from_wide(&buf);
    (!s.is_empty()).then_some(s)
}

/// Shows the shell context menu of `path` at screen point `pt`. Returns
/// true when a command was invoked.
pub fn show_context_menu(owner: Hwnd, path: &str, pt: Point) -> bool {
    let Some(item) = shell_item(path) else {
        return false;
    };
    // SAFETY: BHID_SFUIObject asks the item for its IContextMenu.
    let Ok(menu) = (unsafe { item.BindToHandler::<_, IContextMenu>(None, &BHID_SFUIObject) })
    else {
        return false;
    };
    // SAFETY: standard IContextMenu protocol: fill a popup menu, track it
    // (owner window is ours), invoke the chosen command, destroy the menu.
    // https://learn.microsoft.com/windows/win32/api/shobjidl_core/nn-shobjidl_core-icontextmenu
    unsafe {
        let Ok(hmenu) = CreatePopupMenu() else {
            return false;
        };
        let mut invoked = false;
        if menu
            .QueryContextMenu(hmenu, 0, 1, 0x7FFF, CMF_NORMAL)
            .is_ok()
        {
            owner.set_foreground();
            let cmd = TrackPopupMenuEx(
                hmenu,
                (TPM_RETURNCMD | TPM_RIGHTBUTTON).0,
                pt.x,
                pt.y,
                owner.raw(),
                None,
            );
            if cmd.0 > 0 {
                let info = CMINVOKECOMMANDINFO {
                    cbSize: size_of::<CMINVOKECOMMANDINFO>() as u32,
                    hwnd: HWND(owner.0 as *mut c_void),
                    // MAKEINTRESOURCE(cmd - idCmdFirst)
                    lpVerb: PCSTR(std::ptr::without_provenance::<u8>((cmd.0 - 1) as usize)),
                    nShow: SW_SHOWNORMAL.0,
                    ..Default::default()
                };
                invoked = menu.InvokeCommand(&info).is_ok();
            }
        }
        let _ = DestroyMenu(hmenu);
        invoked
    }
}

/// Folder picker. Returns the chosen file-system path.
pub fn pick_folder(owner: Hwnd) -> Option<String> {
    // SAFETY: in-process common dialog object.
    let dlg: IFileOpenDialog =
        unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) }.ok()?;
    // SAFETY: plain COM calls; Show runs a modal loop on this thread.
    unsafe {
        let opts = dlg.GetOptions().ok()?;
        dlg.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)
            .ok()?;
        dlg.Show(Some(owner.raw())).ok()?;
        let item = dlg.GetResult().ok()?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

/// File type filter of the open and save dialogs: (label, pattern).
pub type FileFilter<'a> = (&'a str, &'a str);

fn set_filter(dlg: &windows::Win32::UI::Shell::IFileDialog, filter: FileFilter<'_>) -> Option<()> {
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    let name = wide(filter.0);
    let spec = wide(filter.1);
    let specs = [COMDLG_FILTERSPEC {
        pszName: pcwstr(&name),
        pszSpec: pcwstr(&spec),
    }];
    // SAFETY: the dialog copies the strings, which outlive the call.
    // https://learn.microsoft.com/windows/win32/api/shobjidl_core/nf-shobjidl_core-ifiledialog-setfiletypes
    unsafe { dlg.SetFileTypes(&specs) }.ok()
}

fn dialog_result(dlg: &windows::Win32::UI::Shell::IFileDialog, owner: Hwnd) -> Option<String> {
    // SAFETY: Show runs a modal loop on this thread; the result string is
    // freed with the COM allocator.
    // https://learn.microsoft.com/windows/win32/api/shobjidl_core/nf-shobjidl_core-ifiledialog-getresult
    unsafe {
        dlg.Show(Some(owner.raw())).ok()?;
        let item = dlg.GetResult().ok()?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

/// "Open" dialog for one file. Returns the chosen path.
pub fn pick_open_file(owner: Hwnd, filter: FileFilter<'_>) -> Option<String> {
    // SAFETY: in-process common dialog object.
    let dlg: IFileOpenDialog =
        unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) }.ok()?;
    let base: windows::Win32::UI::Shell::IFileDialog = dlg.cast().ok()?;
    // SAFETY: plain COM calls.
    unsafe {
        let opts = base.GetOptions().ok()?;
        base.SetOptions(opts | FOS_FORCEFILESYSTEM | windows::Win32::UI::Shell::FOS_FILEMUSTEXIST)
            .ok()?;
    }
    set_filter(&base, filter)?;
    dialog_result(&base, owner)
}

/// "Save as" dialog. `default_name` is the proposed file name and
/// `extension` the extension added when the user types none.
pub fn pick_save_file(
    owner: Hwnd,
    filter: FileFilter<'_>,
    default_name: &str,
    extension: &str,
) -> Option<String> {
    use windows::Win32::UI::Shell::{FOS_OVERWRITEPROMPT, FileSaveDialog, IFileSaveDialog};
    // SAFETY: in-process common dialog object.
    let dlg: IFileSaveDialog =
        unsafe { CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER) }.ok()?;
    let base: windows::Win32::UI::Shell::IFileDialog = dlg.cast().ok()?;
    let name = wide(default_name);
    let ext = wide(extension);
    // SAFETY: plain COM calls; the strings outlive them.
    unsafe {
        let opts = base.GetOptions().ok()?;
        base.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_OVERWRITEPROMPT)
            .ok()?;
        base.SetFileName(pcwstr(&name)).ok()?;
        base.SetDefaultExtension(pcwstr(&ext)).ok()?;
    }
    set_filter(&base, filter)?;
    dialog_result(&base, owner)
}

/// Copies or moves files into `dest` with the shell's own file operation
/// (progress window, conflict questions, undo). Runs on a short-lived
/// thread so that a long copy never blocks the desktop. False if the
/// thread could not start.
/// <https://learn.microsoft.com/windows/win32/api/shobjidl_core/nn-shobjidl_core-ifileoperation>
pub fn transfer(paths: Vec<String>, dest: String, copy: bool) -> bool {
    std::thread::Builder::new()
        .name("bento-fileop".into())
        .spawn(move || {
            use windows::Win32::UI::Shell::{FOF_ALLOWUNDO, FileOperation, IFileOperation};
            let Ok(_com) = crate::com::ComApartment::sta() else {
                return;
            };
            let Some(target) = shell_item(&dest) else {
                return;
            };
            // SAFETY: in-process shell object on this STA thread.
            let Ok(op) = (unsafe {
                CoCreateInstance::<_, IFileOperation>(&FileOperation, None, CLSCTX_INPROC_SERVER)
            }) else {
                return;
            };
            // SAFETY: plain COM calls with live items.
            unsafe {
                let _ = op.SetOperationFlags(FOF_ALLOWUNDO);
                for p in &paths {
                    let Some(item) = shell_item(p) else { continue };
                    let _ = if copy {
                        op.CopyItem(&item, &target, windows::core::PCWSTR::null(), None)
                    } else {
                        op.MoveItem(&item, &target, windows::core::PCWSTR::null(), None)
                    };
                }
                let _ = op.PerformOperations();
            }
        })
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlays_come_from_the_list_one_step_below() {
        assert_eq!(overlay_size(16), 16);
        assert_eq!(overlay_size(32), 32);
        assert_eq!(overlay_size(48), 32);
        assert_eq!(overlay_size(96), 48);
        assert_eq!(overlay_size(256), 48);
    }

    #[test]
    fn shields_are_read_at_a_standard_size() {
        assert_eq!(shield_source_size(32), 16);
        assert_eq!(shield_source_size(48), 32);
        assert_eq!(shield_source_size(96), 256);
        assert_eq!(shield_source_size(256), 256);
    }
}
