//! SSPI with the "Kerberos" package, so Windows never falls back to NTLM here.

use std::ffi::c_void;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{SEC_E_OK, SEC_I_CONTINUE_NEEDED};
use windows_sys::Win32::Security::Authentication::Identity::{
    AcquireCredentialsHandleW, DeleteSecurityContext, FreeContextBuffer, FreeCredentialsHandle,
    ISC_REQ_ALLOCATE_MEMORY, ISC_REQ_DELEGATE, ISC_REQ_INTEGRITY, ISC_REQ_MUTUAL_AUTH,
    ISC_RET_INTEGRITY, ISC_RET_MUTUAL_AUTH, InitializeSecurityContextW, MakeSignature,
    QueryContextAttributesW, SECBUFFER_DATA, SECBUFFER_TOKEN, SECBUFFER_VERSION, SECPKG_ATTR_SIZES,
    SECPKG_CRED_OUTBOUND, SECURITY_NATIVE_DREP, SecBuffer, SecBufferDesc, SecPkgContext_Sizes,
};
use windows_sys::Win32::Security::Credentials::SecHandle;

use super::Error;

const NONE: SecHandle = SecHandle {
    dwLower: 0,
    dwUpper: 0,
};

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Windows' words for a status.
fn error(status: i32) -> Error {
    Error(std::io::Error::from_raw_os_error(status).to_string())
}

fn buffer(kind: u32, data: &mut [u8]) -> SecBuffer {
    SecBuffer {
        cbBuffer: data.len() as u32,
        BufferType: kind,
        pvBuffer: data.as_mut_ptr().cast(),
    }
}

fn description(buffers: &mut [SecBuffer]) -> SecBufferDesc {
    SecBufferDesc {
        ulVersion: SECBUFFER_VERSION,
        cBuffers: buffers.len() as u32,
        pBuffers: buffers.as_mut_ptr(),
    }
}

pub struct Context {
    credentials: SecHandle,
    context: Option<SecHandle>,
    target: Vec<u16>,
    flags: u32,
}

impl Context {
    pub fn new(
        class: &str,
        name: &str,
        realm: Option<&str>,
        delegate: bool,
    ) -> Result<Self, Error> {
        let target = match realm {
            Some(realm) => format!("{class}/{name}@{realm}"),
            None => format!("{class}/{name}"),
        };
        let package = wide("Kerberos");
        let mut credentials = NONE;
        let mut expiry = 0;
        // SAFETY: the signed-in user's own credentials; the pointers are locals.
        let status = unsafe {
            AcquireCredentialsHandleW(
                null(),
                package.as_ptr(),
                SECPKG_CRED_OUTBOUND,
                null(),
                null(),
                None,
                null(),
                &mut credentials,
                &mut expiry,
            )
        };
        if status != SEC_E_OK {
            return Err(error(status));
        }
        Ok(Self {
            credentials,
            context: None,
            target: wide(&target),
            flags: ISC_REQ_ALLOCATE_MEMORY
                | ISC_REQ_MUTUAL_AUTH
                | ISC_REQ_INTEGRITY
                | if delegate { ISC_REQ_DELEGATE } else { 0 },
        })
    }

    pub fn step(&mut self, token: &[u8]) -> Result<(Vec<u8>, bool), Error> {
        let mut token = token.to_vec();
        let mut input = [buffer(SECBUFFER_TOKEN, &mut token)];
        let input = description(&mut input);
        let mut output = [SecBuffer {
            cbBuffer: 0,
            BufferType: SECBUFFER_TOKEN,
            pvBuffer: null_mut(),
        }];
        let mut output_desc = description(&mut output);
        let mut next = self.context.unwrap_or(NONE);
        let (mut got, mut expiry) = (0, 0);
        // SAFETY: handles are this object's, buffers live through the call; the system
        // allocates the output, freed below.
        let status = unsafe {
            InitializeSecurityContextW(
                &self.credentials,
                self.context.as_ref().map_or(null(), std::ptr::from_ref),
                self.target.as_ptr(),
                self.flags,
                0,
                SECURITY_NATIVE_DREP,
                if token.is_empty() { null() } else { &input },
                0,
                &mut next,
                &mut output_desc,
                &mut got,
                &mut expiry,
            )
        };
        let mut sent = Vec::new();
        if !output[0].pvBuffer.is_null() {
            // SAFETY: the system set the pointer and length; freed once.
            unsafe {
                if status >= 0 {
                    sent = std::slice::from_raw_parts(
                        output[0].pvBuffer.cast::<u8>(),
                        output[0].cbBuffer as usize,
                    )
                    .to_vec();
                }
                FreeContextBuffer(output[0].pvBuffer);
            }
        }
        match status {
            SEC_I_CONTINUE_NEEDED => {
                self.context = Some(next);
                Ok((sent, false))
            }
            SEC_E_OK => {
                self.context = Some(next);
                let needed = ISC_RET_MUTUAL_AUTH | ISC_RET_INTEGRITY;
                if got & needed != needed {
                    return Err(super::too_weak());
                }
                Ok((sent, true))
            }
            status => Err(error(status)),
        }
    }

    pub fn mic(&mut self, data: &[u8]) -> Result<Vec<u8>, Error> {
        let context = self.context.as_ref().ok_or_else(super::too_weak)?;
        let mut sizes = SecPkgContext_Sizes {
            cbMaxToken: 0,
            cbMaxSignature: 0,
            cbBlockSize: 0,
            cbSecurityTrailer: 0,
        };
        // SAFETY: the attribute asked for fills exactly this structure.
        let status = unsafe {
            QueryContextAttributesW(
                context,
                SECPKG_ATTR_SIZES,
                (&raw mut sizes).cast::<c_void>(),
            )
        };
        if status != SEC_E_OK {
            return Err(error(status));
        }
        let mut data = data.to_vec();
        let mut signature = vec![0; sizes.cbMaxSignature as usize];
        let mut buffers = [
            buffer(SECBUFFER_DATA, &mut data),
            buffer(SECBUFFER_TOKEN, &mut signature),
        ];
        let message = description(&mut buffers);
        // SAFETY: both buffers live through the call and have the lengths given.
        let status = unsafe { MakeSignature(context, 0, &message, 0) };
        if status != SEC_E_OK {
            return Err(error(status));
        }
        signature.truncate(buffers[1].cbBuffer as usize);
        Ok(signature)
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: handles this object got, released once.
        unsafe {
            if let Some(context) = &self.context {
                DeleteSecurityContext(context);
            }
            FreeCredentialsHandle(&self.credentials);
        }
    }
}
