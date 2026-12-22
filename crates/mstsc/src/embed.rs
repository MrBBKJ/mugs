//! Windows' own RDP client as a control (mstscax, the one mstsc uses) in a child window of
//! the app window, so the desktop shows in the tab. Everything here runs on the UI thread
//! (COM single-threaded apartment): [`Desktop`] is neither `Send` nor `Sync`.
//!
//! The control is reached by name through `IDispatch` (the Windows SDK ships no Rust types
//! for it); hosting uses `atl.dll` from System32 (`AtlAxWin`), as Chromium's RDP host does
//! with ATL. The password goes straight into the control (no Credential Manager); the control
//! checks the server certificate with its own warning dialog.

use zeroize::Zeroizing;

pub struct Settings {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub domain: Option<String>,
    pub password: Option<Zeroizing<String>>,
    /// Desktop size in pixels and Windows' scale (100..500 %).
    pub width: u32,
    pub height: u32,
    pub scale: u32,
    pub clipboard: bool,
    /// The control's keepalive in seconds; 0: off (the control's default).
    pub keepalive: u32,
    pub extras: crate::Extras,
}

/// A rectangle in physical pixels of the parent window's client area.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Values a server accepts, and nothing that could break out of a property.
fn check(s: &Settings) -> Result<(), String> {
    let bad = |v: &str| v.chars().any(char::is_control);
    if s.host.is_empty() || bad(&s.host) || bad(&s.username) || s.domain.as_deref().is_some_and(bad)
    {
        return Err(trs!(
            "niedozwolone znaki w adresie albo nazwie użytkownika",
            "the address or user name has characters that are not allowed"
        )
        .into());
    }
    Ok(())
}

/// What the disconnect reason means for the user: a normal end, or why it failed.
/// `1`–`3`: ended by us, by the user on the server (log off) or by the server.
pub fn ended_text(reason: i32, description: Option<&str>) -> String {
    match (reason, description) {
        (1..=3, _) => trs!("Połączenie zakończone.", "Connection ended.").into(),
        (_, Some(d)) if !d.trim().is_empty() => {
            tr!(
                "Klient RDP Windows: {} (kod {reason})",
                "Windows RDP client: {} (code {reason})",
                d.trim()
            )
        }
        _ => tr!(
            "Klient RDP Windows zakończył połączenie (kod {reason}).",
            "The Windows RDP client ended the connection (code {reason})."
        ),
    }
}

#[cfg(not(windows))]
pub struct Desktop;

#[cfg(not(windows))]
impl Desktop {
    pub fn open(
        _parent: isize,
        settings: Settings,
        _ended: Box<dyn FnOnce(String)>,
    ) -> Result<Desktop, String> {
        check(&settings)?;
        Err(trs!(
            "Klient RDP Windows w karcie działa tylko na Windows.",
            "The Windows RDP client in a tab only works on Windows."
        )
        .into())
    }
    pub fn place(&self, _rect: Option<Rect>) {}
    pub fn resize(&self, _width: u32, _height: u32, _scale: u32) {}
    pub fn focus(&self) {}
}

#[cfg(windows)]
pub use imp::Desktop;

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use super::{Rect, Settings, check, ended_text};
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use windows::Win32::Foundation::{E_NOTIMPL, HWND};
    use windows::Win32::Graphics::Gdi::{
        RDW_ALLCHILDREN, RDW_FRAME, RDW_INVALIDATE, RDW_UPDATENOW, RedrawWindow,
    };
    use windows::Win32::System::Com::{
        DISPATCH_FLAGS, DISPATCH_METHOD, DISPATCH_PROPERTYGET, DISPATCH_PROPERTYPUT, DISPPARAMS,
        EXCEPINFO, IConnectionPoint, IConnectionPointContainer, IDispatch, IDispatch_Impl,
        IDispatch_Vtbl, ITypeInfo,
    };
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
    };
    use windows::Win32::System::Ole::DISPID_PROPERTYPUT;
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GW_CHILD, GW_HWNDNEXT, GWL_STYLE, GetWindow,
        GetWindowLongW, HWND_TOP, SW_HIDE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetWindowLongW, SetWindowPos, ShowWindow,
        WINDOW_EX_STYLE, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_VISIBLE,
    };
    use windows::core::{
        BOOL, BSTR, GUID, HRESULT, HSTRING, IUnknown, Interface, PCWSTR, Result as WinResult,
        implement, interface, s, w,
    };

    /// The control's events (a dispinterface: only `IDispatch::Invoke` is called).
    #[interface("336d5562-efa8-482e-8cb3-c5c0fc7a7db6")]
    unsafe trait IMsTscAxEvents: IDispatch {}

    /// `IMsRdpClient9`: a dual interface; used through its `IDispatch` part.
    const IID_CLIENT9: GUID = GUID::from_u128(0x28904001_04b6_436c_a55b_0af1a0883dc9);
    const DISPID_LOGIN_COMPLETE: i32 = 3;
    const DISPID_DISCONNECTED: i32 = 4;
    /// `MsTscAxNotSafeForScripting`: the class a program (not a web page) hosts.
    const CONTROL: windows::core::PCWSTR = w!("{A41A4187-5A86-4E26-B40A-856F9035D9CB}");

    /// Back on top of the page's WebView2 (it raises itself on resize and focus) and repainted
    /// down to the control: a stale or covered desktop shows as a gray tab.
    fn refresh(hwnd: HWND) {
        // SAFETY: our own child window.
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOP),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            let _ = RedrawWindow(
                Some(hwnd),
                None,
                None,
                RDW_INVALIDATE | RDW_UPDATENOW | RDW_ALLCHILDREN | RDW_FRAME,
            );
        }
    }

    /// WebView2's host window lacks WS_CLIPSIBLINGS and paints over sibling child windows
    /// (our control), so the tab stays gray; add it to every child of `parent`. Idempotent.
    fn clip_siblings(parent: HWND) {
        // SAFETY: plain window-handle calls on the app's own windows.
        unsafe {
            let mut c = GetWindow(parent, GW_CHILD).ok();
            while let Some(w) = c {
                let style = GetWindowLongW(w, GWL_STYLE) as u32;
                if style & WS_CLIPSIBLINGS.0 == 0 {
                    SetWindowLongW(w, GWL_STYLE, (style | WS_CLIPSIBLINGS.0) as i32);
                    let _ = SetWindowPos(
                        w,
                        None,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                    );
                }
                c = GetWindow(w, GW_HWNDNEXT).ok();
            }
        }
    }

    fn err(what: &str, e: windows::core::Error) -> String {
        tr!(
            "Klient RDP Windows ({what}): {}",
            "Windows RDP client ({what}): {}",
            e.message()
        )
    }

    fn dispid(d: &IDispatch, name: &str) -> Result<i32, String> {
        let wide = HSTRING::from(name);
        let names = [PCWSTR(wide.as_ptr())];
        let mut id = 0;
        // SAFETY: one NUL-terminated name and one out slot, both alive across the call.
        unsafe { d.GetIDsOfNames(&GUID::zeroed(), names.as_ptr(), 1, 0x0400, &mut id) }
            .map_err(|e| err(name, e))?;
        Ok(id)
    }

    fn invoke(
        d: &IDispatch,
        name: &str,
        flags: DISPATCH_FLAGS,
        mut args: Vec<VARIANT>,
    ) -> Result<VARIANT, String> {
        // Arguments go last-first.
        args.reverse();
        invoke_in(d, name, flags, &mut args)
    }

    /// [`invoke`] with the arguments already last-first, left to the caller afterwards.
    fn invoke_in(
        d: &IDispatch,
        name: &str,
        flags: DISPATCH_FLAGS,
        args: &mut [VARIANT],
    ) -> Result<VARIANT, String> {
        let id = dispid(d, name)?;
        let mut put = [DISPID_PROPERTYPUT];
        let is_put = flags == DISPATCH_PROPERTYPUT;
        let params = DISPPARAMS {
            rgvarg: if args.is_empty() {
                std::ptr::null_mut()
            } else {
                args.as_mut_ptr()
            },
            rgdispidNamedArgs: if is_put {
                put.as_mut_ptr()
            } else {
                std::ptr::null_mut()
            },
            cArgs: args.len() as u32,
            cNamedArgs: u32::from(is_put),
        };
        let mut result = VARIANT::default();
        let mut info = EXCEPINFO::default();
        // SAFETY: `params` points into `args` and `put`, which outlive the call; the result
        // and exception slots are valid.
        unsafe {
            d.Invoke(
                id,
                &GUID::zeroed(),
                0x0400,
                flags,
                &params,
                Some(&mut result),
                Some(&mut info),
                None,
            )
        }
        .map_err(|e| {
            let detail = info.bstrDescription.to_string();
            if detail.is_empty() {
                err(name, e)
            } else {
                tr!(
                    "Klient RDP Windows ({name}): {detail}",
                    "Windows RDP client ({name}): {detail}"
                )
            }
        })?;
        Ok(result)
    }

    fn put(d: &IDispatch, name: &str, value: impl Into<VARIANT>) -> Result<(), String> {
        invoke(d, name, DISPATCH_PROPERTYPUT, vec![value.into()]).map(drop)
    }

    fn get(d: &IDispatch, name: &str) -> Result<VARIANT, String> {
        invoke(d, name, DISPATCH_PROPERTYGET, Vec::new())
    }

    fn object(d: &IDispatch, name: &str) -> Result<IDispatch, String> {
        IDispatch::try_from(&get(d, name)?).map_err(|e| err(name, e))
    }

    /// The control and what its events need.
    struct Shared {
        hwnd: HWND,
        client: IDispatch,
        logged_in: Cell<bool>,
        /// Size wanted while not logged in yet (applied at login).
        want: Cell<(u32, u32, u32)>,
        ended: RefCell<Option<Ended>>,
    }

    type Ended = Box<dyn FnOnce(String)>;

    impl Shared {
        fn apply_size(&self) {
            if !self.logged_in.get() {
                return;
            }
            let (w, h, scale) = self.want.get();
            // Physical size in millimetres at Windows' 96 DPI times the scale.
            let mm = |px: u32| (f64::from(px) * 25.4 * 100.0 / (96.0 * f64::from(scale))) as u32;
            // Fails on servers without dynamic resolution: the desktop keeps its size.
            let _ = invoke(
                &self.client,
                "UpdateSessionDisplaySettings",
                DISPATCH_METHOD,
                vec![
                    w.into(),
                    h.into(),
                    mm(w).into(),
                    mm(h).into(),
                    0u32.into(),
                    scale.into(),
                    100u32.into(),
                ],
            );
        }

        fn disconnected(&self, reason: i32) {
            self.logged_in.set(false);
            let Some(ended) = self.ended.borrow_mut().take() else {
                return;
            };
            let extended = get(&self.client, "ExtendedDisconnectReason")
                .ok()
                .and_then(|v| i32::try_from(&v).ok())
                .unwrap_or(0);
            let description = invoke(
                &self.client,
                "GetErrorDescription",
                DISPATCH_METHOD,
                vec![(reason as u32).into(), (extended as u32).into()],
            )
            .ok()
            .and_then(|v| BSTR::try_from(&v).ok())
            .map(|b| b.to_string());
            ended(ended_text(reason, description.as_deref()));
        }
    }

    #[implement(IMsTscAxEvents)]
    struct Sink(Rc<Shared>);

    impl IDispatch_Impl for Sink_Impl {
        fn GetTypeInfoCount(&self) -> WinResult<u32> {
            Ok(0)
        }
        fn GetTypeInfo(&self, _: u32, _: u32) -> WinResult<ITypeInfo> {
            Err(E_NOTIMPL.into())
        }
        fn GetIDsOfNames(
            &self,
            _: *const GUID,
            _: *const PCWSTR,
            _: u32,
            _: u32,
            _: *mut i32,
        ) -> WinResult<()> {
            Err(E_NOTIMPL.into())
        }
        fn Invoke(
            &self,
            id: i32,
            _: *const GUID,
            _: u32,
            _: DISPATCH_FLAGS,
            params: *const DISPPARAMS,
            _: *mut VARIANT,
            _: *mut EXCEPINFO,
            _: *mut u32,
        ) -> WinResult<()> {
            match id {
                DISPID_LOGIN_COMPLETE => {
                    self.0.logged_in.set(true);
                    self.0.apply_size();
                    // The first desktop frame arrives now: make sure nothing hides it.
                    refresh(self.0.hwnd);
                }
                DISPID_DISCONNECTED => {
                    // SAFETY: the control passes valid parameters for this event (one long).
                    let reason = unsafe {
                        params
                            .as_ref()
                            .filter(|p| p.cArgs >= 1 && !p.rgvarg.is_null())
                            .and_then(|p| i32::try_from(&*p.rgvarg).ok())
                    };
                    self.0.disconnected(reason.unwrap_or(0));
                }
                _ => {}
            }
            Ok(())
        }
    }

    impl IMsTscAxEvents_Impl for Sink_Impl {}

    pub struct Desktop {
        hwnd: HWND,
        shared: Rc<Shared>,
        events: Option<(IConnectionPoint, u32)>,
    }

    type GetControl = unsafe extern "system" fn(HWND, *mut *mut core::ffi::c_void) -> HRESULT;

    /// Registers the `AtlAxWin` window class (on every open; `atl.dll` stays loaded).
    fn atl() -> Result<GetControl, String> {
        type Init = unsafe extern "system" fn() -> BOOL;
        let missing = || {
            trs!(
                "Brak atl.dll w systemie (klient RDP Windows w karcie).",
                "atl.dll is missing from the system (Windows RDP client in a tab)."
            )
            .to_string()
        };
        // SAFETY: loads a system DLL only from System32; the symbols have these signatures
        // (ATL 3.0 exports `AtlAxWinInit()` and `AtlAxGetControl(HWND, IUnknown**)`).
        unsafe {
            let dll = LoadLibraryExW(w!("atl.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
                .map_err(|_| missing())?;
            let init: Init =
                std::mem::transmute(GetProcAddress(dll, s!("AtlAxWinInit")).ok_or_else(missing)?);
            let get: GetControl = std::mem::transmute(
                GetProcAddress(dll, s!("AtlAxGetControl")).ok_or_else(missing)?,
            );
            if !init().as_bool() {
                return Err(missing());
            }
            Ok(get)
        }
    }

    impl Desktop {
        /// Creates the control (hidden) in `parent` and starts connecting. `ended` gets the
        /// reason once the connection ends or fails; it is called on this thread.
        pub fn open(
            parent: isize,
            s: Settings,
            ended: Box<dyn FnOnce(String)>,
        ) -> Result<Desktop, String> {
            check(&s)?;
            let get_control = atl()?;
            let (w, h) = (s.width.clamp(200, 8192), s.height.clamp(200, 8192));
            // SAFETY: a child of the app window; class and CLSID are NUL-terminated literals.
            let hwnd = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("AtlAxWin"),
                    CONTROL,
                    // Visible but far outside the parent (clipped): a control created hidden is
                    // never in-place activated and stays gray until a lucky resize.
                    WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS | WS_CLIPCHILDREN,
                    -32000,
                    -32000,
                    w as i32,
                    h as i32,
                    Some(HWND(parent as *mut _)),
                    None,
                    None,
                    None,
                )
            }
            .map_err(|e| err("okno", e))?;
            clip_siblings(HWND(parent as *mut _));
            // Until `Desktop` exists (below) every error path destroys the window itself; after
            // that `Desktop::drop` does.
            let unknown = {
                let mut raw = std::ptr::null_mut();
                // SAFETY: `hwnd` is an AtlAxWin window; on success `raw` holds a reference
                // that `from_raw` takes over.
                let hr = unsafe { get_control(hwnd, &mut raw) };
                if hr.is_err() || raw.is_null() {
                    // SAFETY: our own window, not used again.
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                    return Err(trs!(
                        "Nie udało się utworzyć klienta RDP Windows (mstscax.dll).",
                        "Could not create the Windows RDP client (mstscax.dll)."
                    )
                    .into());
                }
                // SAFETY: a valid, owned IUnknown pointer.
                unsafe { IUnknown::from_raw(raw) }
            };
            let client = {
                let mut raw = std::ptr::null_mut();
                // SAFETY: valid out pointer; a dual interface starts with IDispatch's vtable.
                let hr = unsafe { unknown.query(&IID_CLIENT9, &mut raw) };
                if hr.is_err() || raw.is_null() {
                    // SAFETY: as above.
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                    return Err(trs!(
                        "Ten Windows ma za stary klient RDP (potrzebny Windows 8.1+).",
                        "This Windows has a too old RDP client (Windows 8.1+ is needed)."
                    )
                    .into());
                }
                // SAFETY: an owned IMsRdpClient9, used only through its IDispatch part.
                unsafe { IDispatch::from_raw(raw) }
            };
            let shared = Rc::new(Shared {
                hwnd,
                client,
                logged_in: Cell::new(false),
                want: Cell::new((w, h, s.scale.clamp(100, 500))),
                ended: RefCell::new(Some(ended)),
            });
            let mut desktop = Desktop {
                hwnd,
                shared,
                events: None,
            };
            desktop.events = Some(desktop.advise(&unknown)?);
            desktop.connect(&s, w, h)?;
            Ok(desktop)
        }

        fn advise(&self, unknown: &IUnknown) -> Result<(IConnectionPoint, u32), String> {
            let container: IConnectionPointContainer =
                unknown.cast().map_err(|e| err("zdarzenia", e))?;
            // SAFETY: plain COM calls on valid interfaces.
            unsafe {
                let point = container
                    .FindConnectionPoint(&IMsTscAxEvents::IID)
                    .map_err(|e| err("zdarzenia", e))?;
                let sink: IMsTscAxEvents = Sink(self.shared.clone()).into();
                // The sink's IDispatch part (same object; the control asks it for the events IID).
                let cookie = point.Advise(&*sink).map_err(|e| err("zdarzenia", e))?;
                Ok((point, cookie))
            }
        }

        fn connect(&self, s: &Settings, w: u32, h: u32) -> Result<(), String> {
            let c = &self.shared.client;
            put(c, "Server", s.host.as_str())?;
            if !s.username.is_empty() {
                put(c, "UserName", s.username.as_str())?;
            }
            if let Some(d) = &s.domain {
                put(c, "Domain", d.as_str())?;
            }
            put(c, "DesktopWidth", w as i32)?;
            put(c, "DesktopHeight", h as i32)?;
            put(
                c,
                "ColorDepth",
                if matches!(s.extras.colors, 16 | 24 | 32) {
                    s.extras.colors
                } else {
                    32
                } as i32,
            )?;
            let adv = object(c, "AdvancedSettings9")?;
            put(&adv, "RDPPort", i32::from(s.port))?;
            put(&adv, "EnableCredSspSupport", true)?;
            // Warn about an unknown certificate (the control's own dialog), never connect
            // silently.
            put(&adv, "AuthenticationLevel", 2u32)?;
            put(&adv, "RedirectClipboard", s.clipboard)?;
            put(&adv, "SmartSizing", false)?;
            // Drives, printers, smart cards and effects as the host says; a control without one
            // still connects.
            let _ = put(&adv, "RedirectDrives", s.extras.drives);
            let _ = put(&adv, "RedirectPrinters", s.extras.printers);
            // Cards off must stay off: if the control refuses, its own default could pass them.
            let cards = put(&adv, "RedirectSmartCards", s.extras.smart_cards);
            if !s.extras.smart_cards {
                cards?;
            }
            let _ = put(&adv, "PerformanceFlags", s.extras.performance_flags as i32);
            // The control's own keepalive (milliseconds, at least 10 s), so firewalls and NAT
            // keep an idle desktop; an older control without it still connects.
            if s.keepalive > 0 {
                let ms = (s.keepalive.max(10) * 1000) as i32;
                let _ = put(&adv, "KeepAliveInterval", ms);
            }
            if let Some(p) = &s.password {
                // Copies: the UTF-16 buffer and the BSTR in the argument, both zeroed before they are freed.
                // `BSTR::from(&str)` goes through a Vec<u16> it frees unwiped: build the UTF-16
                // here, wiped after use.
                // Reserved up front (never more UTF-16 units than UTF-8 bytes): no reallocation
                // leaves a copy behind.
                let mut wide = zeroize::Zeroizing::new(Vec::<u16>::with_capacity(p.len()));
                wide.extend(p.encode_utf16());
                let mut args = [VARIANT::from(BSTR::from_wide(&wide))];
                let r = invoke_in(&adv, "ClearTextPassword", DISPATCH_PROPERTYPUT, &mut args);
                // SAFETY: `args[0]` is the VT_BSTR made above; the control only reads it.
                wipe(unsafe { &mut (*args[0].Anonymous.Anonymous).Anonymous.bstrVal });
                r?;
            }
            // Windows key combinations go to the server while the desktop has focus.
            if let Ok(sec) = object(c, "SecuredSettings3") {
                let _ = put(&sec, "KeyboardHookMode", 1i32);
                let _ = put(
                    &sec,
                    "AudioRedirectionMode",
                    i32::from(s.extras.sound.min(2)),
                );
            }
            invoke(c, "Connect", DISPATCH_METHOD, Vec::new()).map(drop)
        }

        /// Shows the desktop at `rect` (on top of the page), or hides it (`None`).
        pub fn place(&self, rect: Option<Rect>) {
            // SAFETY: our own child window.
            unsafe {
                match rect {
                    Some(r) if r.width > 0 && r.height > 0 => {
                        let _ = SetWindowPos(
                            self.hwnd,
                            Some(HWND_TOP),
                            r.x,
                            r.y,
                            r.width,
                            r.height,
                            SWP_SHOWWINDOW | SWP_NOACTIVATE,
                        );
                        // Even when the rectangle did not change: no WM_SIZE, no repaint.
                        refresh(self.hwnd);
                    }
                    _ => {
                        let _ = ShowWindow(self.hwnd, SW_HIDE);
                    }
                }
            }
        }

        /// Asks the server for this desktop size (now, or right after login).
        pub fn resize(&self, width: u32, height: u32, scale: u32) {
            self.shared.want.set((
                width.clamp(200, 8192),
                height.clamp(200, 8192),
                scale.clamp(100, 500),
            ));
            self.shared.apply_size();
        }

        /// Gives the desktop the keyboard.
        pub fn focus(&self) {
            // SAFETY: our own child window; the control takes focus from its host.
            unsafe {
                let _ = SetFocus(Some(self.hwnd));
            }
        }
    }

    impl Drop for Desktop {
        fn drop(&mut self) {
            // Closing the tab is not an error to report.
            self.shared.ended.borrow_mut().take();
            let _ = invoke(
                &self.shared.client,
                "Disconnect",
                DISPATCH_METHOD,
                Vec::new(),
            );
            // SAFETY: valid connection point and cookie; our own window, destroyed once.
            unsafe {
                if let Some((point, cookie)) = self.events.take() {
                    let _ = point.Unadvise(cookie);
                }
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }

    /// Zeroes our copy of the password before it is freed.
    fn wipe(b: &mut BSTR) {
        let len = b.len();
        if len > 0 {
            // SAFETY: `len` UTF-16 units of the BSTR's own buffer, which we own.
            unsafe { std::ptr::write_bytes(b.as_ptr() as *mut u16, 0, len) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_normal_end_is_not_an_error_and_failures_say_why() {
        assert_eq!(ended_text(1, None), "Połączenie zakończone.");
        assert_eq!(ended_text(3, Some("x")), "Połączenie zakończone.");
        assert!(
            ended_text(516, Some("Nie można połączyć ")).contains("Nie można połączyć (kod 516)")
        );
        assert!(ended_text(2308, None).contains("2308"));
    }

    #[test]
    #[cfg(not(windows))]
    fn outside_windows_it_refuses() {
        let s = Settings {
            host: "win01".into(),
            port: 3389,
            username: "admin".into(),
            domain: None,
            password: None,
            width: 800,
            height: 600,
            scale: 100,
            clipboard: true,
            keepalive: 30,
            extras: crate::Extras::default(),
        };
        assert!(Desktop::open(0, s, Box::new(|_| {})).is_err());
    }
}
