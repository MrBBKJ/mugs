//! GSS-API (RFC 2744) from MIT Kerberos or Apple's GSS.framework, loaded at run time.

use std::ffi::{c_int, c_void};
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

use lang::trs;
use libloading::Library;

use super::Error;

const LIBRARY: &str = if cfg!(target_os = "macos") {
    "/System/Library/Frameworks/GSS.framework/GSS"
} else {
    "libgssapi_krb5.so.2"
};

const DELEG: u32 = 1;
const MUTUAL: u32 = 2;
const INTEG: u32 = 32;
const CONTINUE_NEEDED: u32 = 1;
/// Calling and routine errors; the low bits are information.
const FAILED: u32 = 0xffff_0000;

#[repr(C)]
struct Buffer {
    length: usize,
    value: *mut c_void,
}

impl Buffer {
    const EMPTY: Self = Self {
        length: 0,
        value: null_mut(),
    };

    /// Read only by the library.
    fn of(data: &[u8]) -> Self {
        Self {
            length: data.len(),
            value: data.as_ptr().cast_mut().cast(),
        }
    }
}

// Apple's headers pack the structures to 2 bytes on Intel.
#[cfg_attr(all(target_os = "macos", target_arch = "x86_64"), repr(C, packed(2)))]
#[cfg_attr(not(all(target_os = "macos", target_arch = "x86_64")), repr(C))]
struct Oid {
    length: u32,
    elements: *const c_void,
}

impl Oid {
    fn of(der: &'static [u8]) -> Self {
        Self {
            length: der.len() as u32,
            elements: der.as_ptr().cast(),
        }
    }
}

/// 1.2.840.113554.1.2.2
const KRB5: &[u8] = b"\x2a\x86\x48\x86\xf7\x12\x01\x02\x02";
/// GSS_C_NT_HOSTBASED_SERVICE: `host@name`.
const HOSTBASED: &[u8] = b"\x2a\x86\x48\x86\xf7\x12\x01\x02\x01\x04";
/// GSS_KRB5_NT_PRINCIPAL_NAME: `host/name@REALM`.
const PRINCIPAL: &[u8] = b"\x2a\x86\x48\x86\xf7\x12\x01\x02\x02\x01";

type Handle = *mut c_void;
type ImportName = unsafe extern "C" fn(*mut u32, *const Buffer, *const Oid, *mut Handle) -> u32;
type InitSecContext = unsafe extern "C" fn(
    *mut u32,
    Handle,
    *mut Handle,
    Handle,
    *const Oid,
    u32,
    u32,
    *const c_void,
    *const Buffer,
    *mut *const Oid,
    *mut Buffer,
    *mut u32,
    *mut u32,
) -> u32;
type GetMic = unsafe extern "C" fn(*mut u32, Handle, u32, *const Buffer, *mut Buffer) -> u32;
type ReleaseBuffer = unsafe extern "C" fn(*mut u32, *mut Buffer) -> u32;
type ReleaseName = unsafe extern "C" fn(*mut u32, *mut Handle) -> u32;
type DeleteSecContext = unsafe extern "C" fn(*mut u32, *mut Handle, *mut Buffer) -> u32;
type DisplayStatus =
    unsafe extern "C" fn(*mut u32, u32, c_int, *const Oid, *mut u32, *mut Buffer) -> u32;

struct Api {
    import_name: ImportName,
    init_sec_context: InitSecContext,
    get_mic: GetMic,
    release_buffer: ReleaseBuffer,
    release_name: ReleaseName,
    delete_sec_context: DeleteSecContext,
    display_status: DisplayStatus,
    /// Never unloaded: the pointers above live in it.
    _library: Library,
}

impl Api {
    fn load() -> Result<Self, libloading::Error> {
        // SAFETY: the system's Kerberos library; its initialisers are safe to run, and each
        // symbol is used with the signature RFC 2744 gives it.
        unsafe {
            let library = Library::new(LIBRARY)?;
            Ok(Self {
                import_name: *library.get(b"gss_import_name\0")?,
                init_sec_context: *library.get(b"gss_init_sec_context\0")?,
                get_mic: *library.get(b"gss_get_mic\0")?,
                release_buffer: *library.get(b"gss_release_buffer\0")?,
                release_name: *library.get(b"gss_release_name\0")?,
                delete_sec_context: *library.get(b"gss_delete_sec_context\0")?,
                display_status: *library.get(b"gss_display_status\0")?,
                _library: library,
            })
        }
    }

    fn get() -> Result<&'static Self, Error> {
        static API: OnceLock<Option<Api>> = OnceLock::new();
        API.get_or_init(|| Self::load().ok())
            .as_ref()
            .ok_or_else(|| {
                Error(
                    trs!(
                        "brak biblioteki Kerberos (GSS-API) w systemie",
                        "the system has no Kerberos (GSS-API) library"
                    )
                    .into(),
                )
            })
    }

    /// Copies a buffer the library filled and gives it back.
    fn take(&self, mut buffer: Buffer) -> Vec<u8> {
        if buffer.value.is_null() {
            return Vec::new();
        }
        // SAFETY: the library set `value` and `length` to memory it owns until released, once.
        unsafe {
            let data =
                std::slice::from_raw_parts(buffer.value.cast::<u8>(), buffer.length).to_vec();
            let mut minor = 0;
            (self.release_buffer)(&mut minor, &mut buffer);
            data
        }
    }

    /// The library's words for a failure; right after the call, on its thread.
    fn error(&self, major: u32, minor: u32) -> Error {
        let mut words: Vec<String> = Vec::new();
        // 1: a GSS-API code, 2: one of the mechanism.
        for (code, kind) in [(major, 1), (minor, 2)] {
            let mut more = 0;
            for _ in 0..8 {
                if code == 0 {
                    break;
                }
                let (mut ignored, mut text) = (0, Buffer::EMPTY);
                // SAFETY: out parameters point at locals.
                let status = unsafe {
                    (self.display_status)(&mut ignored, code, kind, null(), &mut more, &mut text)
                };
                let text = self.take(text);
                if status & FAILED != 0 {
                    break;
                }
                words.push(String::from_utf8_lossy(&text).into_owned());
                if more == 0 {
                    break;
                }
            }
        }
        if words.is_empty() {
            words.push(format!("GSS-API {major:#x}/{minor:#x}"));
        }
        Error(words.join("; "))
    }
}

pub struct Context {
    api: &'static Api,
    name: Handle,
    context: Handle,
    flags: u32,
}

// SAFETY: GSS-API handles may move between threads; every call takes `&mut self`, so no two
// threads use one at once.
unsafe impl Send for Context {}

impl Context {
    pub fn new(
        class: &str,
        name: &str,
        realm: Option<&str>,
        delegate: bool,
    ) -> Result<Self, Error> {
        let api = Api::get()?;
        let (text, kind) = match realm {
            Some(realm) => (format!("{class}/{name}@{realm}"), PRINCIPAL),
            None => (format!("{class}@{name}"), HOSTBASED),
        };
        let mut this = Self {
            api,
            name: null_mut(),
            context: null_mut(),
            flags: MUTUAL | INTEG | if delegate { DELEG } else { 0 },
        };
        let (mut minor, input, oid) = (0, Buffer::of(text.as_bytes()), Oid::of(kind));
        // SAFETY: `input` and `oid` outlive the call, which copies what it keeps.
        let major = unsafe { (api.import_name)(&mut minor, &input, &oid, &mut this.name) };
        if major & FAILED != 0 {
            return Err(api.error(major, minor));
        }
        Ok(this)
    }

    pub fn step(&mut self, token: &[u8]) -> Result<(Vec<u8>, bool), Error> {
        let (mut minor, mut got, mut output) = (0, 0, Buffer::EMPTY);
        let (mech, input) = (Oid::of(KRB5), Buffer::of(token));
        let mut actual: *const Oid = null();
        // SAFETY: the name and context are this object's; no credential means the user's own
        // ticket; everything else points at locals or `token` for the length of the call.
        let major = unsafe {
            (self.api.init_sec_context)(
                &mut minor,
                null_mut(),
                &mut self.context,
                self.name,
                &mech,
                self.flags,
                0,
                null(),
                if token.is_empty() { null() } else { &input },
                &mut actual,
                &mut output,
                &mut got,
                null_mut(),
            )
        };
        let failure = (major & FAILED != 0).then(|| self.api.error(major, minor));
        let output = self.api.take(output);
        if let Some(error) = failure {
            return Err(error);
        }
        if major & CONTINUE_NEEDED != 0 {
            return Ok((output, false));
        }
        // SAFETY: on completion `actual` is null or a static OID of the library.
        let krb5 = !actual.is_null()
            && unsafe {
                let oid = actual.read_unaligned();
                let (length, elements) = (oid.length, oid.elements);
                std::slice::from_raw_parts(elements.cast::<u8>(), length as usize) == KRB5
            };
        if !krb5 || got & (MUTUAL | INTEG) != MUTUAL | INTEG {
            return Err(super::too_weak());
        }
        Ok((output, true))
    }

    pub fn mic(&mut self, data: &[u8]) -> Result<Vec<u8>, Error> {
        let (mut minor, input, mut output) = (0, Buffer::of(data), Buffer::EMPTY);
        // SAFETY: a completed context of this object; `data` outlives the call.
        let major = unsafe { (self.api.get_mic)(&mut minor, self.context, 0, &input, &mut output) };
        let failure = (major & FAILED != 0).then(|| self.api.error(major, minor));
        let output = self.api.take(output);
        failure.map_or(Ok(output), Err)
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        let mut minor = 0;
        // SAFETY: each handle is null or this object's, released once.
        unsafe {
            if !self.context.is_null() {
                (self.api.delete_sec_context)(&mut minor, &mut self.context, null_mut());
            }
            if !self.name.is_null() {
                (self.api.release_name)(&mut minor, &mut self.name);
            }
        }
    }
}
