//! Windows printers and silent printing through WebView2.
//!
//! Silent print sends the current page to a named printer with no dialog.
//! The page must already show only the receipt, because the print uses
//! whatever the webview is displaying.

use serde::Serialize;
use std::sync::Mutex;
use std::time::Duration;
use tauri::WebviewWindow;

const PRINT_TIMEOUT: Duration = Duration::from_secs(120);
static PRINT_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstalledPrinter {
    pub name: String,
    pub is_default: bool,
}

pub fn list_printers() -> Result<Vec<InstalledPrinter>, String> {
    #[cfg(windows)]
    {
        windows_printers::list()
    }
    #[cfg(not(windows))]
    {
        Ok(Vec::new())
    }
}

/// Prints the current webview page to `printer` and waits until the printer
/// accepts or rejects the job.
pub fn print_silent(window: &WebviewWindow, printer: &str, paper_width_mm: i64) -> Result<(), String> {
    let printer = printer.trim();
    if printer.is_empty() {
        return Err("choose a printer in Settings".into());
    }
    if !(40..=300).contains(&paper_width_mm) {
        return Err("paper width must be between 40 and 300 mm".into());
    }
    let _guard = PRINT_LOCK
        .lock()
        .map_err(|_| "printer lock poisoned".to_string())?;
    #[cfg(windows)]
    {
        windows_print::print(window, printer, paper_width_mm)
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        Err("silent printing is available on Windows".into())
    }
}

/// Sends raw printer commands, such as ESC/POS, through the Windows spooler.
pub fn print_raw(printer: &str, title: &str, bytes: &[u8]) -> Result<(), String> {
    let printer = printer.trim();
    if printer.is_empty() {
        return Err("choose a printer in Settings".into());
    }
    let _guard = PRINT_LOCK
        .lock()
        .map_err(|_| "printer lock poisoned".to_string())?;
    #[cfg(windows)]
    {
        windows_raw::print(printer, title, bytes)
    }
    #[cfg(not(windows))]
    {
        let _ = (title, bytes);
        Err("thermal printing is available on Windows".into())
    }
}

#[cfg(windows)]
mod windows_raw {
    use windows_sys::Win32::Graphics::Printing::{
        AbortPrinter, ClosePrinter, EndDocPrinter, EndPagePrinter, OpenPrinterW, StartDocPrinterW,
        StartPagePrinter, WritePrinter, DOC_INFO_1W, PRINTER_HANDLE,
    };

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct Handle(PRINTER_HANDLE);

    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe { ClosePrinter(self.0) };
        }
    }

    pub fn print(printer: &str, title: &str, bytes: &[u8]) -> Result<(), String> {
        let name = wide(printer);
        let mut handle = PRINTER_HANDLE::default();
        if unsafe { OpenPrinterW(name.as_ptr(), &mut handle, std::ptr::null()) } == 0 {
            return Err(format!("cannot open printer {printer}"));
        }
        let handle = Handle(handle);
        let mut doc_name = wide(title);
        let mut datatype = wide("RAW");
        let info = DOC_INFO_1W {
            pDocName: doc_name.as_mut_ptr(),
            pOutputFile: std::ptr::null_mut(),
            pDatatype: datatype.as_mut_ptr(),
        };
        if unsafe { StartDocPrinterW(handle.0, 1, &info) } == 0 {
            return Err(format!("{printer} did not accept a thermal print job"));
        }
        let sent = unsafe { write_all(handle.0, bytes) };
        if let Err(error) = sent {
            unsafe { AbortPrinter(handle.0) };
            return Err(error);
        }
        if unsafe { EndDocPrinter(handle.0) } == 0 {
            return Err("the printer did not finish the job".into());
        }
        Ok(())
    }

    unsafe fn write_all(handle: PRINTER_HANDLE, bytes: &[u8]) -> Result<(), String> {
        if StartPagePrinter(handle) == 0 {
            return Err("cannot start the print page".into());
        }
        let mut offset = 0;
        while offset < bytes.len() {
            let chunk = &bytes[offset..];
            let mut written = 0u32;
            let ok = WritePrinter(handle, chunk.as_ptr().cast(), chunk.len() as u32, &mut written);
            if ok == 0 || written == 0 {
                return Err("cannot send data to the printer".into());
            }
            offset += written as usize;
        }
        if EndPagePrinter(handle) == 0 {
            return Err("cannot finish the print page".into());
        }
        Ok(())
    }
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn installed_printers_can_be_listed() {
        let printers = super::list_printers().unwrap();
        assert!(
            printers.iter().all(|printer| !printer.name.is_empty()),
            "every listed printer has a name"
        );
    }
}

#[cfg(windows)]
mod windows_printers {
    use super::InstalledPrinter;
    use windows_sys::Win32::Graphics::Printing::{
        EnumPrintersW, GetDefaultPrinterW, PRINTER_ENUM_CONNECTIONS, PRINTER_ENUM_LOCAL,
        PRINTER_INFO_4W,
    };

    pub fn list() -> Result<Vec<InstalledPrinter>, String> {
        let default = default_printer();
        let mut needed = 0u32;
        let mut returned = 0u32;
        let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
        unsafe {
            EnumPrintersW(
                flags,
                std::ptr::null(),
                4,
                std::ptr::null_mut(),
                0,
                &mut needed,
                &mut returned,
            );
        }
        if needed == 0 {
            return Ok(Vec::new());
        }
        let mut buffer = vec![0u8; needed as usize];
        let ok = unsafe {
            EnumPrintersW(
                flags,
                std::ptr::null(),
                4,
                buffer.as_mut_ptr(),
                needed,
                &mut needed,
                &mut returned,
            )
        };
        if ok == 0 {
            return Err("cannot list printers".into());
        }
        let infos = unsafe {
            std::slice::from_raw_parts(buffer.as_ptr() as *const PRINTER_INFO_4W, returned as usize)
        };
        let mut printers: Vec<InstalledPrinter> = infos
            .iter()
            .map(|info| {
                let name = wide_ptr(info.pPrinterName);
                let is_default = default.as_ref() == Some(&name);
                InstalledPrinter { name, is_default }
            })
            .filter(|printer| !printer.name.is_empty())
            .collect();
        printers.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        Ok(printers)
    }

    fn default_printer() -> Option<String> {
        let mut chars = 0u32;
        unsafe {
            GetDefaultPrinterW(std::ptr::null_mut(), &mut chars);
        }
        if chars == 0 {
            return None;
        }
        let mut buffer = vec![0u16; chars as usize];
        let ok = unsafe { GetDefaultPrinterW(buffer.as_mut_ptr(), &mut chars) };
        if ok == 0 {
            return None;
        }
        let name = String::from_utf16_lossy(&buffer);
        let name = name.trim_end_matches('\0').trim().to_string();
        if name.is_empty() {
            None
        } else {
            Some(name)
        }
    }

    fn wide_ptr(ptr: *const u16) -> String {
        if ptr.is_null() {
            return String::new();
        }
        unsafe {
            let mut len = 0usize;
            while *ptr.add(len) != 0 {
                len += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
        }
    }
}

#[cfg(windows)]
mod windows_print {
    use super::PRINT_TIMEOUT;
    use std::sync::mpsc;
    use tauri::WebviewWindow;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2Environment6, ICoreWebView2PrintSettings2, ICoreWebView2_16,
        COREWEBVIEW2_PRINT_ORIENTATION_PORTRAIT, COREWEBVIEW2_PRINT_STATUS_PRINTER_UNAVAILABLE,
        COREWEBVIEW2_PRINT_STATUS_SUCCEEDED,
    };
    use webview2_com::PrintCompletedHandler;
    use windows::core::{Interface, HSTRING, PCWSTR};

    pub fn print(window: &WebviewWindow, printer: &str, paper_width_mm: i64) -> Result<(), String> {
        let (tx, rx) = mpsc::channel();
        let printer = printer.to_string();
        window
            .with_webview(move |webview| {
                let started = start_print(&webview, &printer, paper_width_mm, tx.clone());
                if let Err(error) = started {
                    let _ = tx.send(Err(error));
                }
            })
            .map_err(|err| format!("cannot reach the printer: {err}"))?;

        match rx.recv_timeout(PRINT_TIMEOUT) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                Err("the printer did not finish in time".into())
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err("printing stopped before the printer answered".into())
            }
        }
    }

    fn start_print(
        webview: &tauri::webview::PlatformWebview,
        printer: &str,
        paper_width_mm: i64,
        tx: mpsc::Sender<Result<(), String>>,
    ) -> Result<(), String> {
        unsafe {
            let core = webview
                .controller()
                .CoreWebView2()
                .map_err(|err| format!("cannot open the print view: {err}"))?;
            let core16: ICoreWebView2_16 = core
                .cast()
                .map_err(|_| "this WebView2 runtime cannot print without a dialog".to_string())?;
            let environment: ICoreWebView2Environment6 = webview
                .environment()
                .cast()
                .map_err(|_| "this WebView2 runtime cannot print without a dialog".to_string())?;
            let settings = environment
                .CreatePrintSettings()
                .map_err(|err| format!("cannot prepare print settings: {err}"))?;
            let settings2: ICoreWebView2PrintSettings2 = settings
                .cast()
                .map_err(|_| "this WebView2 runtime cannot choose a printer".to_string())?;

            let width_in = paper_width_mm as f64 / 25.4;
            let height_in = 297.0 / 25.4;
            settings
                .SetPageWidth(width_in)
                .and_then(|_| settings.SetPageHeight(height_in))
                .and_then(|_| settings.SetMarginTop(0.0))
                .and_then(|_| settings.SetMarginBottom(0.0))
                .and_then(|_| settings.SetMarginLeft(0.0))
                .and_then(|_| settings.SetMarginRight(0.0))
                .and_then(|_| settings.SetShouldPrintBackgrounds(true))
                .and_then(|_| settings.SetShouldPrintHeaderAndFooter(false))
                .and_then(|_| settings.SetScaleFactor(1.0))
                .and_then(|_| settings.SetOrientation(COREWEBVIEW2_PRINT_ORIENTATION_PORTRAIT))
                .map_err(|err| format!("cannot set the page size: {err}"))?;
            settings2
                .SetCopies(1)
                .map_err(|err| format!("cannot set copies: {err}"))?;
            let printer_name = HSTRING::from(printer);
            settings2
                .SetPrinterName(PCWSTR(printer_name.as_ptr()))
                .map_err(|err| format!("cannot choose printer {printer}: {err}"))?;

            let handler = PrintCompletedHandler::create(Box::new(move |error, status| {
                // Keep the printer name alive until the print job finishes.
                let _keep_name = &printer_name;
                let result = if error.is_err() {
                    Err("printing failed".into())
                } else if status == COREWEBVIEW2_PRINT_STATUS_SUCCEEDED {
                    Ok(())
                } else if status == COREWEBVIEW2_PRINT_STATUS_PRINTER_UNAVAILABLE {
                    Err("the printer is missing, offline, or in an error state".into())
                } else {
                    Err("the printer did not accept the job".into())
                };
                let _ = tx.send(result);
                Ok(())
            }));
            core16
                .Print(&settings, &handler)
                .map_err(|err| format!("cannot start printing: {err}"))?;
        }
        Ok(())
    }
}
