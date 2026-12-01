use image::{ImageBuffer, Rgb};
use std::fs::File;
use std::io::{BufWriter, Cursor, Write};
#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

#[cfg(target_os = "windows")]
use windows_sys::Win32::{
    Foundation::{HWND, POINT},
    Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        GetDIBits, GetMonitorInfoW, MonitorFromPoint, ReleaseDC, SelectObject, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, MONITORINFO, MONITOR_DEFAULTTONEAREST, SRCCOPY,
    },
    UI::WindowsAndMessaging::{GetCursorPos, GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN},
};

static OVERLAY_EXCLUDE_RECTS: OnceLock<Mutex<Vec<[i32; 4]>>> = OnceLock::new();

fn overlay_rects_store() -> &'static Mutex<Vec<[i32; 4]>> {
    OVERLAY_EXCLUDE_RECTS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Registers physical desktop pixel `[left, top, right, bottom]` rectangles for
/// the companion overlay UI so screen captures mask them out instead of self-reading.
pub fn set_overlay_exclude_rects(rects: Vec<[i32; 4]>) {
    if let Ok(mut guard) = overlay_rects_store().lock() {
        if *guard != rects {
            *guard = rects;
        }
    }
}

fn mask_overlay_rects(img: &mut ImageBuffer<Rgb<u8>, Vec<u8>>, origin_x: i32, origin_y: i32) {
    let rects = match overlay_rects_store().lock() {
        Ok(guard) => guard.clone(),
        Err(_) => return,
    };
    let w = img.width() as i32;
    let h = img.height() as i32;
    const MASK_COLOR: Rgb<u8> = Rgb([20, 20, 24]);

    for r in rects {
        let left = (r[0] - origin_x - 4).clamp(0, w);
        let top = (r[1] - origin_y - 4).clamp(0, h);
        let right = (r[2] - origin_x + 4).clamp(0, w);
        let bottom = (r[3] - origin_y + 4).clamp(0, h);
        for y in top..bottom {
            for x in left..right {
                img.put_pixel(x as u32, y as u32, MASK_COLOR);
            }
        }
    }
}

fn encode_rgb_to_jpeg_base64(img: &ImageBuffer<Rgb<u8>, Vec<u8>>) -> Result<String, String> {
    let width = img.width();
    let height = img.height();

    // Scale down to max 1024x768 to keep prompt snappy and vision fast
    let (thumb_w, thumb_h) = if width > 1024 || height > 768 {
        let ratio = (1024.0 / width as f32).min(768.0 / height as f32);
        (
            (width as f32 * ratio) as u32,
            (height as f32 * ratio) as u32,
        )
    } else {
        (width, height)
    };

    let resized = image::imageops::resize(
        img,
        thumb_w.max(1),
        thumb_h.max(1),
        image::imageops::FilterType::Triangle,
    );

    let mut jpeg_bytes = Vec::new();
    let mut cursor = Cursor::new(&mut jpeg_bytes);

    resized
        .write_to(&mut cursor, image::ImageFormat::Jpeg)
        .map_err(|e| format!("Failed to encode JPEG: {e}"))?;

    use base64::Engine;
    Ok(base64::engine::general_purpose::STANDARD.encode(&jpeg_bytes))
}

#[cfg(target_os = "windows")]
fn active_monitor_rect() -> (i32, i32, i32, i32) {
    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut pt) != 0 {
            let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            if !hmon.is_null() {
                let mut mi: MONITORINFO = std::mem::zeroed();
                mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                if GetMonitorInfoW(hmon, &mut mi) != 0 {
                    let mw = mi.rcMonitor.right - mi.rcMonitor.left;
                    let mh = mi.rcMonitor.bottom - mi.rcMonitor.top;
                    if mw > 0 && mh > 0 {
                        return (mi.rcMonitor.left, mi.rcMonitor.top, mw, mh);
                    }
                }
            }
        }
        (
            0,
            0,
            GetSystemMetrics(SM_CXSCREEN),
            GetSystemMetrics(SM_CYSCREEN),
        )
    }
}

#[cfg(target_os = "windows")]
fn capture_screen_rgb() -> Result<ImageBuffer<Rgb<u8>, Vec<u8>>, String> {
    unsafe {
        let (origin_x, origin_y, width, height) = active_monitor_rect();

        if width <= 0 || height <= 0 {
            return Err("Invalid screen dimensions".to_string());
        }

        let h_wnd: HWND = std::ptr::null_mut();
        let h_dc = GetDC(h_wnd);
        if h_dc.is_null() {
            return Err("Failed to get desktop DC".to_string());
        }

        let mem_dc = CreateCompatibleDC(h_dc);
        if mem_dc.is_null() {
            ReleaseDC(h_wnd, h_dc);
            return Err("Failed to create compatible DC".to_string());
        }

        let h_bitmap = CreateCompatibleBitmap(h_dc, width, height);
        if h_bitmap.is_null() {
            DeleteDC(mem_dc);
            ReleaseDC(h_wnd, h_dc);
            return Err("Failed to create bitmap".to_string());
        }

        let old_obj = SelectObject(mem_dc, h_bitmap);
        let blt_res = BitBlt(
            mem_dc, 0, 0, width, height, h_dc, origin_x, origin_y, SRCCOPY,
        );

        if blt_res == 0 {
            SelectObject(mem_dc, old_obj);
            DeleteObject(h_bitmap);
            DeleteDC(mem_dc);
            ReleaseDC(h_wnd, h_dc);
            return Err("BitBlt failed".to_string());
        }

        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = width;
        bmi.bmiHeader.biHeight = -height; // Top-down DIB
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;

        let buf_size = (width as usize) * (height as usize) * 4;
        let mut raw_bytes = vec![0u8; buf_size];

        let get_di_res = GetDIBits(
            mem_dc,
            h_bitmap,
            0,
            height as u32,
            raw_bytes.as_mut_ptr() as *mut _,
            &mut bmi,
            DIB_RGB_COLORS,
        );

        SelectObject(mem_dc, old_obj);
        DeleteObject(h_bitmap);
        DeleteDC(mem_dc);
        ReleaseDC(h_wnd, h_dc);

        if get_di_res == 0 {
            return Err("GetDIBits failed".to_string());
        }

        // Convert BGRA to RGB ImageBuffer
        let mut img: ImageBuffer<Rgb<u8>, Vec<u8>> = ImageBuffer::new(width as u32, height as u32);

        for y in 0..height as u32 {
            for x in 0..width as u32 {
                let idx = ((y * (width as u32) + x) * 4) as usize;
                let b = raw_bytes[idx];
                let g = raw_bytes[idx + 1];
                let r = raw_bytes[idx + 2];
                img.put_pixel(x, y, Rgb([r, g, b]));
            }
        }

        mask_overlay_rects(&mut img, origin_x, origin_y);
        Ok(img)
    }
}

#[cfg(target_os = "macos")]
fn capture_screen_rgb() -> Result<ImageBuffer<Rgb<u8>, Vec<u8>>, String> {
    let display = core_graphics::display::CGDisplay::main();
    let cg_image = display
        .image()
        .ok_or_else(|| "CGDisplay::main().image() returned None (check Screen Recording permission in macOS System Settings)".to_string())?;

    let width = cg_image.width();
    let height = cg_image.height();
    let bytes_per_row = cg_image.bytes_per_row();
    let data = cg_image.data();
    let raw = data.bytes();

    if width == 0 || height == 0 || raw.is_empty() {
        return Err("Captured macOS screen image is empty".to_string());
    }

    let mut img: ImageBuffer<Rgb<u8>, Vec<u8>> = ImageBuffer::new(width as u32, height as u32);

    for y in 0..height {
        let row_offset = y * bytes_per_row;
        for x in 0..width {
            let idx = row_offset + x * 4;
            if idx + 3 <= raw.len() {
                // CoreGraphics CGDisplay::image() provides 32-bit BGRA bytes
                let b = raw[idx];
                let g = raw[idx + 1];
                let r = raw[idx + 2];
                img.put_pixel(x as u32, y as u32, Rgb([r, g, b]));
            }
        }
    }

    mask_overlay_rects(&mut img, 0, 0);
    Ok(img)
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn capture_screen_rgb() -> Result<ImageBuffer<Rgb<u8>, Vec<u8>>, String> {
    Err("Screen capture is currently implemented on Windows and macOS only".to_string())
}

fn write_rgb_bmp(img: &ImageBuffer<Rgb<u8>, Vec<u8>>, path: &Path) -> Result<(), String> {
    let width = img.width();
    let height = img.height();
    let row_bytes = (width as usize).saturating_mul(3);
    let row_stride = (row_bytes + 3) & !3;
    let pad_len = row_stride - row_bytes;
    let pixel_size = (row_stride as u32).saturating_mul(height);
    let file_size = 54u32.saturating_add(pixel_size);

    let file = File::create(path).map_err(|e| format!("Failed creating BMP {:?}: {e}", path))?;
    let mut w = BufWriter::new(file);

    // 14-byte BITMAPFILEHEADER
    w.write_all(b"BM").map_err(|e| e.to_string())?;
    w.write_all(&file_size.to_le_bytes())
        .map_err(|e| e.to_string())?;
    w.write_all(&0u32.to_le_bytes())
        .map_err(|e| e.to_string())?;
    w.write_all(&54u32.to_le_bytes())
        .map_err(|e| e.to_string())?;

    // 40-byte BITMAPINFOHEADER (negative height = top-down BGR)
    w.write_all(&40u32.to_le_bytes())
        .map_err(|e| e.to_string())?;
    w.write_all(&(width as i32).to_le_bytes())
        .map_err(|e| e.to_string())?;
    w.write_all(&(-(height as i32)).to_le_bytes())
        .map_err(|e| e.to_string())?;
    w.write_all(&1u16.to_le_bytes())
        .map_err(|e| e.to_string())?;
    w.write_all(&24u16.to_le_bytes())
        .map_err(|e| e.to_string())?;
    w.write_all(&0u32.to_le_bytes())
        .map_err(|e| e.to_string())?;
    w.write_all(&pixel_size.to_le_bytes())
        .map_err(|e| e.to_string())?;
    w.write_all(&0i32.to_le_bytes())
        .map_err(|e| e.to_string())?;
    w.write_all(&0i32.to_le_bytes())
        .map_err(|e| e.to_string())?;
    w.write_all(&0u32.to_le_bytes())
        .map_err(|e| e.to_string())?;
    w.write_all(&0u32.to_le_bytes())
        .map_err(|e| e.to_string())?;

    let mut row_buf = Vec::with_capacity(row_stride);
    let pad = [0u8; 3];
    for y in 0..height {
        row_buf.clear();
        for x in 0..width {
            let p = img.get_pixel(x, y);
            row_buf.push(p[2]);
            row_buf.push(p[1]);
            row_buf.push(p[0]);
        }
        if pad_len > 0 {
            row_buf.extend_from_slice(&pad[..pad_len]);
        }
        w.write_all(&row_buf)
            .map_err(|e| format!("Failed writing BMP pixel data: {e}"))?;
    }
    w.flush()
        .map_err(|e| format!("Failed flushing BMP {:?}: {e}", path))
}

pub fn capture_screen_base64() -> Result<String, String> {
    let img = capture_screen_rgb()?;
    encode_rgb_to_jpeg_base64(&img)
}

/// Captures full-resolution current screen text using zero-VRAM OS-native OCR
/// over lossless pixels (with our companion UI overlay masked out).
pub fn capture_screen_ocr_text(cache_dir: &Path) -> Result<String, String> {
    let started = Instant::now();
    let img = capture_screen_rgb()?;
    let _ = std::fs::create_dir_all(cache_dir);
    let ocr_img_path = cache_dir.join("ocr_screen.bmp");
    write_rgb_bmp(&img, &ocr_img_path)?;

    let ocr_res = run_os_ocr(&ocr_img_path);
    let _ = std::fs::remove_file(&ocr_img_path);

    let raw = ocr_res?;
    let lines: Vec<&str> = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let mut joined = lines.join("\n");

    const MAX_OCR_CHARS: usize = 5000;
    if joined.chars().count() > MAX_OCR_CHARS {
        joined = joined.chars().take(MAX_OCR_CHARS).collect();
        joined.push_str("\n...[OCR truncated]");
    }
    if joined.is_empty() {
        joined = "[No readable text detected on current screen]".to_string();
    }

    println!(
        "[OCR] Captured {} chars from current screen in {}ms",
        joined.len(),
        started.elapsed().as_millis()
    );
    Ok(joined)
}

#[cfg(target_os = "windows")]
fn run_os_ocr(img_path: &Path) -> Result<String, String> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let escaped_path = img_path.to_string_lossy().replace('\'', "''");
    let script = format!(
        "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
         Add-Type -AssemblyName System.Runtime.WindowsRuntime; \
         [void][Windows.Graphics.Imaging.BitmapDecoder, Windows.Graphics, ContentType = WindowsRuntime]; \
         [void][Windows.Graphics.Imaging.SoftwareBitmap, Windows.Graphics, ContentType = WindowsRuntime]; \
         [void][Windows.Media.Ocr.OcrEngine, Windows.Foundation, ContentType = WindowsRuntime]; \
         [void][Windows.Media.Ocr.OcrResult, Windows.Foundation, ContentType = WindowsRuntime]; \
         $asTask = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {{ $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' }})[0]; \
         function Await($op, $t) {{ $task = $asTask.MakeGenericMethod($t).Invoke($null, @($op)); $task.Wait(-1) | Out-Null; $task.Result }}; \
         $fs = [System.IO.File]::OpenRead('{escaped_path}'); \
         $ras = [System.IO.WindowsRuntimeStreamExtensions]::AsRandomAccessStream($fs); \
         $decoder = Await ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($ras)) ([Windows.Graphics.Imaging.BitmapDecoder]); \
         $sbmp = Await ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap]); \
         $sbmp = [Windows.Graphics.Imaging.SoftwareBitmap]::Convert($sbmp, [Windows.Graphics.Imaging.BitmapPixelFormat]::Bgra8, [Windows.Graphics.Imaging.BitmapAlphaMode]::Ignore); \
         $eng = [Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages(); \
         if (-not $eng) {{ throw 'Windows OCR language pack unavailable' }}; \
         $res = Await ($eng.RecognizeAsync($sbmp)) ([Windows.Media.Ocr.OcrResult]); \
         $ras.Dispose(); $fs.Dispose(); \
         $words = @(); \
         foreach ($ln in $res.Lines) {{ foreach ($wd in $ln.Words) {{ $r = $wd.BoundingRect; $words += [PSCustomObject]@{{ Text = $wd.Text; X = $r.X; Y = $r.Y + ($r.Height * 0.5); H = $r.Height }} }} }}; \
         if ($words.Count -eq 0) {{ '' }} else {{ \
           $sorted = $words | Sort-Object Y, X; \
           $rows = New-Object System.Collections.ArrayList; \
           foreach ($wd in $sorted) {{ \
             $placed = $false; \
             for ($i = $rows.Count - 1; $i -ge 0; $i--) {{ \
               $row = $rows[$i]; \
               $tol = [Math]::Max($row.AvgH, $wd.H) * 0.65; \
               if ([Math]::Abs($wd.Y - $row.AvgY) -le $tol) {{ [void]$row.Items.Add($wd); $placed = $true; break }} \
             }}; \
             if (-not $placed) {{ $items = New-Object System.Collections.ArrayList; [void]$items.Add($wd); [void]$rows.Add([PSCustomObject]@{{ AvgY = $wd.Y; AvgH = $wd.H; Items = $items }}) }} \
           }}; \
           ($rows | ForEach-Object {{ (($_.Items | Sort-Object X) | ForEach-Object {{ $_.Text }}) -join ' ' }}) -join \"`n\" \
         }}"
    );

    let mut cmd = Command::new("powershell");
    cmd.args(["-NoProfile", "-Command", &script]);
    cmd.creation_flags(CREATE_NO_WINDOW);

    let out = cmd
        .output()
        .map_err(|e| format!("Failed launching WinRT OCR: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("WinRT OCR failed: {stderr}"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

#[cfg(target_os = "macos")]
fn run_os_ocr(img_path: &Path) -> Result<String, String> {
    let escaped = img_path
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    let swift = format!(
        "import Vision\nimport AppKit\n\
         guard let img = NSImage(contentsOfFile: \"{escaped}\"), \
         let cg = img.cgImage(forProposedRect: nil, context: nil, hints: nil) else {{ exit(1) }}\n\
         let req = VNRecognizeTextRequest()\n\
         req.recognitionLevel = .accurate\n\
         let handler = VNImageRequestHandler(cgImage: cg, options: [:])\n\
         try handler.perform([req])\n\
         for obs in req.results ?? [] {{ if let top = obs.topCandidates(1).first {{ print(top.string) }} }}"
    );
    let out = Command::new("/usr/bin/swift")
        .args(["-e", &swift])
        .output()
        .map_err(|e| format!("Failed launching macOS Vision OCR: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("macOS Vision OCR failed: {stderr}"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn run_os_ocr(img_path: &Path) -> Result<String, String> {
    let out = Command::new("tesseract")
        .arg(img_path)
        .arg("stdout")
        .output()
        .map_err(|e| format!("OCR requires tesseract in PATH: {e}"))?;
    if !out.status.success() {
        return Err("tesseract OCR failed".to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_rgb_bmp_produces_valid_padded_bitmap() {
        let mut img: ImageBuffer<Rgb<u8>, Vec<u8>> = ImageBuffer::new(3, 2);
        img.put_pixel(0, 0, Rgb([10, 20, 30]));
        img.put_pixel(2, 1, Rgb([40, 50, 60]));

        let path = std::env::temp_dir().join("test_shrimp_ocr_bmp.bmp");
        write_rgb_bmp(&img, &path).unwrap();

        let data = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);

        assert_eq!(&data[0..2], b"BM");
        // width = 3 -> row_bytes = 9 -> stride = 12 -> 2 rows = 24 bytes + 54 header = 78 bytes
        assert_eq!(data.len(), 78);
        assert_eq!(u32::from_le_bytes(data[2..6].try_into().unwrap()), 78);
        // BGR order for (0,0) = (10,20,30) -> [30, 20, 10]
        assert_eq!(&data[54..57], &[30, 20, 10]);
    }

    #[test]
    fn mask_overlay_rects_blanks_only_excluded_region() {
        set_overlay_exclude_rects(vec![[10, 10, 20, 20]]);
        let mut img: ImageBuffer<Rgb<u8>, Vec<u8>> =
            ImageBuffer::from_pixel(40, 40, Rgb([250, 250, 250]));
        mask_overlay_rects(&mut img, 0, 0);

        assert_eq!(*img.get_pixel(15, 15), Rgb([20, 20, 24]));
        assert_eq!(*img.get_pixel(0, 0), Rgb([250, 250, 250]));
        set_overlay_exclude_rects(Vec::new());
    }
}
