//! Shell helpers running in this process: icons, shortcut targets, context
//! menus and the folder picker.
//!
//! Showing a shell context menu loads the registered shell extensions into
//! Bento Desk's own process. That is the documented behavior of
//! `IContextMenu` and affects no other process.

use std::ffi::c_void;

use bento_core::geometry::{Point, dip_to_px, px_to_dip};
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

/// Smallest system image list whose icons are not smaller than `size`
/// pixels. The sizes of the lists follow the system DPI (16, 32 and 48
/// pixels at 96 DPI; 20, 40 and 60 at 120), except the jumbo one (256).
/// COM must be initialized on this thread.
fn image_list_for(size: i32) -> Option<IImageList> {
    let list = |id: u32| -> Option<IImageList> {
        // SAFETY: plain list identifier.
        // https://learn.microsoft.com/windows/win32/api/shellapi/nf-shellapi-shgetimagelist
        unsafe { SHGetImageList(id as i32) }.ok()
    };
    [SHIL_SMALL, SHIL_LARGE, SHIL_EXTRALARGE]
        .into_iter()
        .filter_map(list)
        .find(|l| {
            let (mut w, mut h) = (0, 0);
            // SAFETY: valid out pointers.
            unsafe { l.GetIconSize(&mut w, &mut h) }.is_ok() && w >= size
        })
        .or_else(|| list(SHIL_JUMBO))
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
    let list = image_list_for(size)?;
    // SAFETY: the icon returned by GetIcon is ours to destroy.
    unsafe {
        let hicon = list.GetIcon(index, ILD_TRANSPARENT.0).ok()?;
        let img = hicon_image(hicon);
        let _ = DestroyIcon(hicon);
        img
    }
}

/// Image of an overlay of the system image list for icons of `size` pixels.
fn overlay_image(overlay: i32, size: i32) -> Option<Image> {
    let list = image_list_for(size)?;
    // SAFETY: the icon returned by GetIcon is ours to destroy.
    unsafe {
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
    /// Overlay over the bottom-left corner (shortcut arrow...), at the
    /// size Explorer draws it (see [`overlay_layout`]).
    pub overlay: Option<Image>,
    /// Shield of a program that runs as administrator, over the
    /// bottom-right corner, already scaled to half the icon size.
    pub shield: Option<Image>,
    /// Label drawn like Explorer draws it (see [`icon_label_image`]),
    /// centered under the image.
    pub label: Option<Image>,
}

/// Images of a desktop item for icons of `size` pixels on a desktop drawn
/// for `dpi`, its label `name` laid out in `label_width` pixels. Icon handlers may need a
/// single-threaded apartment: call from an STA thread.
pub fn desktop_item_image(
    path: &str,
    name: &str,
    size: i32,
    label_width: i32,
    dpi: u32,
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
        Some((_, ov)) if ov > 0 => {
            let (source, drawn) = overlay_layout(size, dpi);
            overlay_image(ov, source).and_then(|o| scale_fant(o, drawn))
        }
        _ => None,
    };
    let shield = has_shield(path)
        .then(|| {
            let content = sys.and_then(|(index, _)| small_jumbo_icon(index, size, dpi));
            shield_for(size, content, dpi)
        })
        .flatten();
    Some(DesktopItemImage {
        image,
        overlay,
        shield,
        label: icon_label_image(name, label_width, dpi),
    })
}

/// Space Explorer leaves on each side of the text of an icon label
/// (measured: where it cuts a long word with an ellipsis).
const LABEL_MARGIN: i32 = 2;

/// Label of a desktop icon drawn like Explorer draws it: GDI text in the
/// icon title font at `dpi`, white, centered, two lines at most
/// with an ellipsis, ClearType when the system uses it, over a soft dark
/// shadow. Premultiplied, `width` pixels wide.
///
/// Like in the list view of Explorer, the text is drawn white on black and
/// every pixel it touches is opaque.
pub fn icon_label_image(text: &str, width: i32, dpi: u32) -> Option<Image> {
    use windows::Win32::Foundation::{COLORREF, RECT};
    use windows::Win32::Graphics::Gdi::{
        CreateDIBSection, CreateFontIndirectW, DT_CALCRECT, DT_CENTER, DT_EDITCONTROL,
        DT_END_ELLIPSIS, DT_NOPREFIX, DT_WORD_ELLIPSIS, DT_WORDBREAK, DrawTextW, GdiFlush,
        GetTextMetricsW, LOGFONTW, SelectObject, SetBkMode, SetTextColor, TEXTMETRICW, TRANSPARENT,
    };
    use windows::Win32::UI::HiDpi::SystemParametersInfoForDpi;
    use windows::Win32::UI::WindowsAndMessaging::SPI_GETICONTITLELOGFONT;

    if text.is_empty() || width <= 0 {
        return None;
    }
    let mut lf = LOGFONTW::default();
    // SAFETY: `lf` is a LOGFONTW of the size given.
    unsafe {
        SystemParametersInfoForDpi(
            SPI_GETICONTITLELOGFONT.0,
            size_of::<LOGFONTW>() as u32,
            Some(&mut lf as *mut LOGFONTW as *mut c_void),
            0,
            dpi,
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
        let height = 2 * line + 3;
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
                // A word wider than the label is cut with an ellipsis, not
                // broken over two lines.
                let flags = DT_CENTER
                    | DT_WORDBREAK
                    | DT_EDITCONTROL
                    | DT_WORD_ELLIPSIS
                    | DT_END_ELLIPSIS
                    | DT_NOPREFIX;
                // Like Explorer, the lines are centered in a box as wide as
                // the longest one, itself centered: the rounding of short
                // lines then matches. It keeps a margin on each side.
                let mut calc = RECT {
                    left: 0,
                    top: 0,
                    right: (width - 2 * LABEL_MARGIN).max(1),
                    bottom: 2 * line,
                };
                let mut w: Vec<u16> = text.encode_utf16().collect();
                DrawTextW(dc, &mut w, &mut calc, flags | DT_CALCRECT);
                let used = calc.right.clamp(1, width);
                let left = (width - used) / 2;
                std::ptr::write_bytes(bits as *mut u8, 0, n);
                let mut w: Vec<u16> = text.encode_utf16().collect();
                let mut r = RECT {
                    left,
                    top: 0,
                    right: left + used,
                    bottom: 2 * line,
                };
                DrawTextW(dc, &mut w, &mut r, flags);
                let _ = GdiFlush();
                let mut px = std::slice::from_raw_parts(bits as *const u8, n).to_vec();
                SelectObject(dc, old_bmp);
                let _ = DeleteObject(HGDIOBJ(bmp.0));
                add_label_shadow(&mut px, width as usize);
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

/// Fills the alpha of white text drawn on black (BGRA, `width` pixels per
/// row) as Explorer does for the icon labels: opaque where there is text,
/// elsewhere a black shadow, blurred and falling to the bottom right. Each
/// text pixel adds 1/16 to those from 1 to the left to 2 to the right and
/// from 1 above to 3 below (measured on the desktop list view: exact within
/// 1/255 on every label).
fn add_label_shadow(px: &mut [u8], width: usize) {
    let width = width.max(1);
    let height = px.len() / 4 / width;
    let text: Vec<bool> = px
        .chunks_exact(4)
        .map(|p| p[0] > 0 || p[1] > 0 || p[2] > 0)
        .collect();
    for (i, p) in px.chunks_exact_mut(4).enumerate() {
        if text[i] {
            p[3] = 255;
            continue;
        }
        let (x, y) = (i % width, i / width);
        let near = (y.saturating_sub(3)..(y + 2).min(height))
            .flat_map(|ty| (x.saturating_sub(2)..(x + 2).min(width)).map(move |tx| ty * width + tx))
            .filter(|&t| text[t])
            .count();
        p[3] = (near * 255 / 16).min(255) as u8;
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

/// Overlay (shortcut arrow...) Explorer draws over a desktop icon of
/// `size` pixels: the size of the image list it reads it from, and the
/// size it draws it at, scaled down with WIC's Fant filter. Measured:
/// unscaled up to 48 pixels (16 below 32, then 32); above, growing from
/// 32 to 96 as the icon goes from 48 to 256 pixels, read from the
/// smallest list that is not smaller. Measured at 96 DPI, scaled for the
/// others.
fn overlay_layout(size: i32, dpi: u32) -> (i32, i32) {
    let drawn = match px_to_dip(size, dpi) {
        ..32 => 16,
        32..=48 => 32,
        s => 32 + (s - 48) * 4 / 13,
    };
    let source = [16, 32, 48]
        .into_iter()
        .find(|&s| s >= drawn)
        .map_or(256, |s| dip_to_px(s, dpi));
    (source, dip_to_px(drawn, dpi))
}

/// Shield Explorer draws over the bottom-right quarter of a desktop icon
/// of `size` pixels: the size it reads it at, and the size it scales it
/// to (Fant) before scaling it again to half the icon. It puts the shield
/// in the image of its list (32, 48 or 256 pixels), then scales that
/// image to the icon size (measured at 96 DPI: exact from 20 to 160
/// pixels). The jumbo list does not follow the DPI.
fn shield_layout(size: i32, dpi: u32) -> (i32, i32) {
    let px = |v| dip_to_px(v, dpi);
    match px_to_dip(size, dpi) {
        ..=32 => (px(16), px(16)),
        33..=48 => (px(32), px(24)),
        _ => (256, 128),
    }
}

/// Size of an icon that has no image as large as `size` pixels, which
/// Explorer then shows centered at its own size: the jumbo image list
/// keeps such an icon unscaled in its top-left corner. `None` for icons
/// of 48 pixels (at 96 DPI) or less (other lists) and for real large icons.
fn small_jumbo_icon(index: i32, size: i32, dpi: u32) -> Option<i32> {
    if px_to_dip(size, dpi) <= 48 {
        return None;
    }
    let img = system_list_image(index, 256)?;
    if img.width != 256 || img.height != 256 {
        return None;
    }
    small_icon_extent(&img).filter(|&c| c < size)
}

/// Size (16, 32 or 48) of an icon drawn in the top-left corner of `img`,
/// the rest transparent; `None` when it goes further.
fn small_icon_extent(img: &Image) -> Option<i32> {
    let w = img.width as usize;
    let extent = img
        .pixels
        .chunks_exact(4)
        .enumerate()
        .filter(|(_, p)| p[3] > 0)
        .map(|(i, _)| (i % w).max(i / w) + 1)
        .max()?;
    [16, 32, 48].into_iter().find(|&s| s >= extent as i32)
}

/// Shield over a desktop icon of `size` pixels, to draw over the
/// bottom-right corner of the icon at its own size. Its size and place
/// follow the icon Explorer shows: `content` pixels when it is a smaller
/// icon shown centered, the shield then sitting in the corner of that
/// icon (measured), transparent pixels filling the rest of the corner.
fn shield_for(size: i32, content: Option<i32>, dpi: u32) -> Option<Image> {
    let c = content.filter(|&c| c < size).unwrap_or(size);
    let (source, in_list) = shield_layout(c, dpi);
    let shield = scale_fant(scale_fant(shield_image(source)?, in_list)?, c / 2)?;
    if c == size {
        return Some(shield);
    }
    let side = size - shield_offset(size, c);
    let mut corner = Image::new(side as u32, side as u32);
    for y in 0..shield.height.min(corner.height) as usize {
        let from = y * shield.width as usize * 4;
        let to = y * corner.width as usize * 4;
        let n = shield.width.min(corner.width) as usize * 4;
        corner.pixels[to..to + n].copy_from_slice(&shield.pixels[from..from + n]);
    }
    Some(corner)
}

/// Where the shield of an icon of `content` pixels shown centered in a
/// square of `size` pixels starts, from its top-left corner: the middle
/// of that icon.
fn shield_offset(size: i32, content: i32) -> i32 {
    (size - content) / 2 + content / 2
}

/// `img` (premultiplied) scaled to `size` pixels square with WIC's Fant
/// filter, as Explorer scales icons. Unchanged at its own size.
fn scale_fant(img: Image, size: i32) -> Option<Image> {
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
        WICBitmapInterpolationModeFant,
    };

    let size = size.max(1) as u32;
    if img.width == size && img.height == size {
        return Some(img);
    }
    // SAFETY: in-process WIC factory; COM initialized by the caller. The
    // bitmap copies the pixels it is given.
    // https://learn.microsoft.com/windows/win32/api/wincodec/nf-wincodec-iwicimagingfactory-createbitmapfrommemory
    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let src = wic
            .CreateBitmapFromMemory(
                img.width,
                img.height,
                &GUID_WICPixelFormat32bppPBGRA,
                img.width * 4,
                &img.pixels,
            )
            .ok()?;
        let scaler = wic.CreateBitmapScaler().ok()?;
        scaler
            .Initialize(&src, size, size, WICBitmapInterpolationModeFant)
            .ok()?;
        let mut out = Image::new(size, size);
        scaler
            .CopyPixels(std::ptr::null(), size * 4, &mut out.pixels)
            .ok()?;
        Some(out)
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
    fn overlays_are_scaled_like_explorer_does() {
        // (icon size, (list read, size drawn)) measured on Explorer.
        for (size, layout) in [
            (16, (16, 16)),
            (24, (16, 16)),
            (32, (32, 32)),
            (48, (32, 32)),
            (52, (48, 33)),
            (72, (48, 39)),
            (96, (48, 46)),
            (100, (48, 48)),
            (104, (256, 49)),
            (128, (256, 56)),
            (200, (256, 78)),
            (256, (256, 96)),
        ] {
            assert_eq!(overlay_layout(size, 96), layout, "icon size {size}");
        }
        // 48 at 125 %: 60-pixel icons, arrow of the 40-pixel list.
        assert_eq!(overlay_layout(60, 120), (40, 40));
    }

    #[test]
    fn shields_go_through_the_image_list_size() {
        assert_eq!(shield_layout(20, 96), (16, 16));
        assert_eq!(shield_layout(32, 96), (16, 16));
        assert_eq!(shield_layout(36, 96), (32, 24));
        assert_eq!(shield_layout(48, 96), (32, 24));
        assert_eq!(shield_layout(52, 96), (256, 128));
        assert_eq!(shield_layout(256, 96), (256, 128));
        assert_eq!(shield_layout(60, 120), (40, 30));
    }

    #[test]
    fn small_icons_are_found_in_the_jumbo_corner() {
        let mut img = Image::new(256, 256);
        assert_eq!(small_icon_extent(&img), None);
        img.pixels[(47 * 256 + 10) * 4 + 3] = 255;
        assert_eq!(small_icon_extent(&img), Some(48));
        let mut img = Image::new(256, 256);
        img.pixels[(5 * 256 + 31) * 4 + 3] = 255;
        assert_eq!(small_icon_extent(&img), Some(32));
        img.pixels[(200 * 256 + 3) * 4 + 3] = 255;
        assert_eq!(small_icon_extent(&img), None);
    }

    #[test]
    fn shield_of_a_centered_small_icon_sits_in_its_corner() {
        // Measured: an icon of 48 pixels shown in 96, 64 and 52 has its
        // shield from (48, 48), (32, 32) and (26, 26).
        assert_eq!(shield_offset(96, 48), 48);
        assert_eq!(shield_offset(64, 48), 32);
        assert_eq!(shield_offset(52, 48), 26);
        assert_eq!(shield_offset(96, 96), 48);
    }

    #[test]
    fn fant_scaling_keeps_a_plain_color() {
        let com = crate::com::ComApartment::sta();
        let mut img = Image::new(48, 48);
        for p in img.pixels.chunks_exact_mut(4) {
            p.copy_from_slice(&[10, 20, 30, 255]);
        }
        let out = scale_fant(img, 46).unwrap();
        assert_eq!((out.width, out.height), (46, 46));
        assert!(out.pixels.chunks_exact(4).all(|p| p == [10, 20, 30, 255]));
        drop(com);
    }

    #[test]
    fn label_shadow_is_blurred_like_explorer() {
        // One text pixel at (3, 2), then two rows of four.
        let (w, h) = (9, 8);
        let mut px = vec![0u8; w * h * 4];
        px[(2 * w + 3) * 4 + 1] = 58;
        add_label_shadow(&mut px, w);
        let alpha = |px: &[u8], x: usize, y: usize| px[(y * w + x) * 4 + 3];
        assert_eq!(alpha(&px, 3, 2), 255, "text is opaque, even an edge");
        for (x, y) in [(2, 1), (5, 1), (2, 5), (5, 5)] {
            assert_eq!(alpha(&px, x, y), 15, "({x}, {y})");
        }
        for (x, y) in [(1, 2), (6, 2), (3, 0), (3, 6)] {
            assert_eq!(alpha(&px, x, y), 0, "({x}, {y})");
        }
        let mut px = vec![0u8; w * h * 4];
        for i in [2 * w + 2, 2 * w + 3, 2 * w + 4, 2 * w + 5] {
            px[i * 4..i * 4 + 3].fill(255);
            px[(i + w) * 4..(i + w) * 4 + 3].fill(255);
        }
        add_label_shadow(&mut px, w);
        assert_eq!(alpha(&px, 4, 1), 63);
        assert_eq!(alpha(&px, 4, 4), 127);
        assert_eq!(alpha(&px, 4, 6), 63);
    }

    /// Rows of a label image holding text (the shadow is black).
    fn text_rows(img: &Image) -> Vec<u32> {
        (0..img.height)
            .filter(|&y| {
                (0..img.width).any(|x| img.pixels[((y * img.width + x) * 4 + 1) as usize] > 200)
            })
            .collect()
    }

    #[test]
    fn long_word_labels_end_with_an_ellipsis_on_one_line() {
        // Explorer cuts a word wider than the label with an ellipsis
        // instead of breaking it over two lines.
        let long = icon_label_image("99_seal2dagger_P.pak", 76, 96).unwrap();
        let two = icon_label_image("Visual Studio Code", 76, 96).unwrap();
        let (long_rows, two_rows) = (text_rows(&long), text_rows(&two));
        let last = |rows: &[u32]| *rows.last().unwrap();
        assert!(
            last(&long_rows) < long.height / 2,
            "one line expected, text down to row {} of {}",
            last(&long_rows),
            long.height
        );
        assert!(last(&two_rows) >= two.height / 2, "two lines expected");
    }

    #[test]
    fn labels_leave_a_margin_on_each_side() {
        // Measured on the desktop with a 96-pixel spacing: the ellipsis
        // comes one letter earlier than in the full width.
        let img = icon_label_image("99_seal2dagger_P.pak", 96, 96).unwrap();
        let cols: Vec<u32> = (0..img.width)
            .filter(|&x| {
                (0..img.height).any(|y| img.pixels[((y * img.width + x) * 4 + 1) as usize] > 200)
            })
            .collect();
        let used = cols.last().unwrap() - cols.first().unwrap() + 1;
        assert!(used <= 92, "text {used} pixels wide");
    }
}
